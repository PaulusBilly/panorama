//! The report as the user reads and copies it. Both come from the same rows, so nothing is
//! copied that was not shown.
use super::*;
use crate::{
    performance::{Device, Profile, Renderer, View},
    settings_metrics::Memory,
};

const UNKNOWN: &str = "Not measured";

pub struct Section {
    pub title: String,
    pub rows: Vec<(&'static str, String)>,
}

/// A snapshot: reading it doesn't change it, and what is copied is what was read.
pub struct Report {
    pub sections: Vec<Section>,
}

/// The computer, without its name or the GPU's free-form one.
pub struct Machine {
    profile: Profile,
    device: Device,
    memory: Memory,
}

impl Machine {
    pub fn new(view: &View, memory: Memory) -> Self {
        Self {
            profile: view.decision.profile,
            device: view.device.clone(),
            memory,
        }
    }

    fn section(&self) -> Section {
        let device = &self.device;
        let gpu = device.gpu.as_ref();
        Section {
            title: "This computer".into(),
            rows: vec![
                (
                    "Panorama",
                    format!("{} on {}", env!("CARGO_PKG_VERSION"), system()),
                ),
                ("Performance", self.profile.label().into()),
                (
                    "Processor",
                    known(device.cores, |cores| format!("{cores} logical cores")),
                ),
                (
                    "System memory",
                    known(device.memory_bytes, |bytes| {
                        format!("{:.0} GB", bytes as f64 / (1u64 << 30) as f64)
                    }),
                ),
                ("Graphics", known(gpu, |gpu| vendor(&gpu.name).into())),
                (
                    "Graphics driver",
                    match gpu {
                        Some(gpu) if gpu.software => "None, Windows draws on the CPU".into(),
                        gpu => known(
                            gpu.and_then(|gpu| gpu.driver.as_deref())
                                .and_then(driver_version),
                            |version| version,
                        ),
                    },
                ),
                (
                    "Hardware decoding support",
                    known(device.decoders.summary(), |list| list),
                ),
                ("Panorama memory now", memory(self.memory)),
            ],
        }
    }
}

fn system() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        other => other,
    }
}

fn known<T>(value: Option<T>, text: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| UNKNOWN.to_owned(), text)
}

/// The maker only: a driver writes the full name and may put anything in it.
fn vendor(name: &str) -> &'static str {
    let name = name.to_lowercase();
    [
        ("nvidia", "NVIDIA"),
        ("geforce", "NVIDIA"),
        ("radeon", "AMD"),
        ("amd", "AMD"),
        ("intel", "Intel"),
        ("apple", "Apple"),
        ("qualcomm", "Qualcomm"),
        ("adreno", "Qualcomm"),
        ("microsoft", "Microsoft"),
    ]
    .into_iter()
    .find_map(|(word, vendor)| name.contains(word).then_some(vendor))
    .unwrap_or("Other")
}

/// Windows driver versions are four numbers; anything else is left out.
fn driver_version(version: &str) -> Option<String> {
    let parts = version
        .split('.')
        .map(|part| part.parse::<u16>().ok())
        .collect::<Option<Vec<_>>>()?;
    (parts.len() == 4).then(|| {
        parts
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(".")
    })
}

fn memory(memory: Memory) -> String {
    let mib = |bytes: u64| format!("{:.0} MiB", bytes as f64 / (1u64 << 20) as f64);
    let ram = known(memory.ram_bytes, mib);
    let gpu = if cfg!(target_os = "macos") {
        "shared with RAM".into()
    } else {
        known(memory.gpu_bytes, mib)
    };
    format!("RAM {ram} · GPU {gpu}")
}

fn time(value: Option<Duration>) -> String {
    known(value, |time| format!("{} ms", time.as_millis()))
}

fn count(value: Option<u64>) -> String {
    value.map_or_else(|| "not reported".into(), |count| count.to_string())
}

fn level(level: Level, unit: &str) -> String {
    known(level.last, |last| {
        let lowest = level.lowest.unwrap_or(last);
        format!("{last:.1} {unit} last · {lowest:.1} {unit} lowest")
    })
}

/// What went wrong with an addon, and what to do about it.
fn trouble(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::Offline => "Couldn’t connect. Check the connection.",
        FailureKind::Network => "Server error. Try again later or check the addon.",
        FailureKind::RateLimited => "Too many requests. Wait a few minutes, then try again.",
        FailureKind::Timeout => "No answer in time. Try again.",
        FailureKind::InvalidResponse => "Unreadable answer. Update or reinstall the addon.",
        FailureKind::TooLarge => "Answer too large. Narrow the addon’s filters.",
        FailureKind::InvalidInput => "Can’t be asked about this video.",
        FailureKind::Storage => "Couldn’t use local storage. Free some disk space.",
    }
}

fn category(error: PlaybackError) -> &'static str {
    match error {
        PlaybackError::Runtime(problem) => match problem {
            RuntimeProblem::RunningFromZip => "Running from a zip",
            RuntimeProblem::Missing => "Playback library missing",
            RuntimeProblem::Blocked => "Playback library blocked",
            RuntimeProblem::WrongVersion => "Playback library version",
            RuntimeProblem::Unsupported => "Unsupported system",
        },
        PlaybackError::NoSource => "No playable source",
        PlaybackError::ChooseCopy => "Waiting for a choice of copy",
        PlaybackError::SourceUnavailable => "Source unavailable",
        PlaybackError::SourceExpired => "Source expired",
        PlaybackError::SourceNotReady => "Source not ready yet",
        PlaybackError::RateLimited => "Rate limited",
        PlaybackError::VideoServerUnavailable => "Video server unavailable",
        PlaybackError::NoPeers => "No torrent peers",
        PlaybackError::NoVideoFile => "No video in the source",
        PlaybackError::TorrentCache => "Torrent cache unusable",
        PlaybackError::Network => "Connection lost",
        PlaybackError::Decode => "Couldn’t decode the video",
        PlaybackError::VideoOutput => "Couldn’t draw video",
        PlaybackError::Unknown => "Unknown",
    }
}

impl Attempt {
    fn section(&self, now: Instant) -> Section {
        let stage = |stage: Stage| time(self.stages[stage as usize]);
        let minutes = now.saturating_duration_since(self.started).as_secs() / 60;
        let mut rows = vec![
            (
                "Started",
                format!(
                    "{}{}",
                    match minutes {
                        0 => "Less than a minute ago".to_owned(),
                        1 => "1 minute ago".to_owned(),
                        minutes => format!("{minutes} minutes ago"),
                    },
                    if self.continues {
                        ", continuing the play before it"
                    } else {
                        ""
                    }
                ),
            ),
            (
                "Result",
                match self.end {
                    None => "Still open".into(),
                    Some(End::Finished) => "Reached the end".into(),
                    Some(End::Stopped) => "Closed before the end".into(),
                    Some(End::Failed(error)) => category(error).into(),
                    Some(End::Redrawn(trouble)) => format!(
                        "Reopened with another {}",
                        match trouble {
                            Trouble::Renderer => "renderer",
                            Trouble::Decoder => "decoder",
                            Trouble::Stuck => "decoder or renderer after showing nothing",
                        }
                    ),
                },
            ),
        ];
        if let Some(End::Failed(error)) = self.end {
            rows.push(("Next step", error.message().into()));
        }
        if self.kind == Kind::Film {
            self.lookup_rows(&mut rows);
        }
        rows.push((
            "Transport",
            match self.transport {
                None => UNKNOWN.into(),
                Some(Transport::File) => "Local file".into(),
                Some(Transport::Torrent) => "Torrent".into(),
                Some(Transport::Direct) => "Direct, fetched by libmpv".into(),
                Some(Transport::Proxy { transfer, reason }) => format!(
                    "Local proxy, {}{}",
                    match transfer {
                        HttpTransfer::Chunked => "Standard",
                        HttpTransfer::Adaptive => "Efficiency",
                    },
                    match reason {
                        "cleartext" => " (not HTTPS)",
                        "not_ranged" => " (no byte ranges)",
                        "manifest" => " (playlist)",
                        "probe_failed" => " (direct check failed)",
                        "other_origin" => " (other server)",
                        _ => "",
                    }
                ),
            },
        ));
        let streamed = !matches!(self.transport, Some(Transport::File));
        if streamed {
            rows.extend([
                ("Connection opened", UNKNOWN.into()),
                (
                    "Source answered",
                    match self.probe {
                        Some(Probe {
                            result: ProbeResult::Failed,
                            status,
                        }) => status.map_or("Failed without a response".into(), |status| {
                            format!("Failed with status {status}")
                        }),
                        _ => stage(Stage::Answered),
                    },
                ),
                ("Source ready", stage(Stage::Resolved)),
                ("First media byte", UNKNOWN.into()),
            ]);
        }
        rows.extend([
            ("Player started", stage(Stage::PlayerStarted)),
            ("File opened", stage(Stage::Opened)),
            ("First media buffered", stage(Stage::Buffered)),
            ("Decoder chosen", stage(Stage::Decoder)),
            (
                "Playback restarted",
                match self.stages[Stage::Restarted as usize] {
                    Some(_) => format!("{}, first picture inferred", stage(Stage::Restarted)),
                    None => UNKNOWN.into(),
                },
            ),
            ("First frame on screen", UNKNOWN.into()),
            ("Position moved", stage(Stage::Moved)),
        ]);
        if streamed {
            let retries = self.retries;
            rows.extend([
                (
                    "Retries",
                    match (self.transport, retries.count) {
                        (Some(Transport::Proxy { .. }), 0) => "0".into(),
                        (Some(Transport::Proxy { .. }), count) => format!(
                            "{count}, {} after silence, last status {}",
                            retries.stalled,
                            retries
                                .last_status
                                .map_or("none".into(), |status| status.to_string())
                        ),
                        // libmpv and the torrent engine retry on their own.
                        _ => UNKNOWN.into(),
                    },
                ),
                (
                    "Connections",
                    known(self.parallel, |count| count.to_string()),
                ),
                ("Download", level(self.download, "Mbps")),
                (
                    "Source bitrate",
                    known(self.source_mbps, |rate| format!("{rate:.1} Mbps")),
                ),
            ]);
        }
        rows.extend([
            ("Buffer", level(self.buffer, "s")),
            (
                "Buffer limit",
                known(self.buffer_limit, |bytes| format!("{} MiB", bytes >> 20)),
            ),
            ("Stalls", self.stalls.to_string()),
            (
                "Renderer",
                match (self.renderer, self.setup) {
                    (Some(name), _) => {
                        let light = match self.light {
                            Some(true) => ", light",
                            _ => "",
                        };
                        format!("{name}{light}")
                    }
                    (None, Some(setup)) => format!(
                        "{} requested, not confirmed",
                        match setup.renderer {
                            Renderer::GpuNext => "GPU Next",
                            Renderer::Gpu => "GPU",
                        }
                    ),
                    (None, None) => UNKNOWN.into(),
                },
            ),
            (
                "Decoder",
                match (self.decoder, self.codec) {
                    (Some(decoder), Some(codec)) => format!("{decoder} · {codec}"),
                    (Some(decoder), None) => decoder.into(),
                    (None, Some(codec)) => format!("{UNKNOWN} · {codec}"),
                    (None, None) => UNKNOWN.into(),
                },
            ),
            (
                "Hardware decoding",
                known(self.setup, |setup| {
                    if setup.hardware { "Allowed" } else { "Off" }.into()
                }),
            ),
            (
                "Dropped frames",
                format!(
                    "{} late · {} skipped",
                    count(self.dropped.output),
                    count(self.dropped.decoder)
                ),
            ),
            ("Panorama memory", memory(self.memory)),
        ]);
        if let Some(party) = self.party {
            rows.extend([
                (
                    "Watch party",
                    if party.host { "Host" } else { "Guest" }.into(),
                ),
                (
                    "Party connection",
                    format!(
                        "{} direct · {} relayed · {} unsettled",
                        party.direct, party.relayed, party.unsettled
                    ),
                ),
                (
                    "Party drift",
                    if party.host {
                        "None, the host sets the timeline".into()
                    } else {
                        known(party.drift, |drift| format!("{:+.0} ms", drift * 1000.0))
                    },
                ),
            ]);
        }
        Section {
            title: match self.kind {
                Kind::Film => format!("Play {}", self.id),
                Kind::Test => format!("Play {} (test clip)", self.id),
            },
            rows,
        }
    }

    fn lookup_rows(&self, rows: &mut Vec<(&'static str, String)>) {
        let Some(lookup) = &self.lookup else {
            rows.push(("Source lookup", UNKNOWN.into()));
            return;
        };
        rows.push((
            "Source lookup",
            match (lookup.failure, lookup.finished) {
                (Some(kind), _) => trouble(kind).into(),
                _ if lookup.nobody_asked => "No installed addon offers sources for this".into(),
                (None, Some(took)) => format!("Finished in {} ms", took.as_millis()),
                (None, None) => "Addons still answering".into(),
            },
        ));
        rows.push(("First addon answer", time(lookup.first_answer)));
        rows.push(("First playable source", time(lookup.first_playable)));
        for (index, answer) in lookup.answers.iter().enumerate() {
            let text = match answer {
                Answer::Sources { found, playable } => {
                    format!("{found} sources, {playable} playable")
                }
                Answer::Empty => "Answered with no sources".into(),
                Answer::Failed(kind) => trouble(*kind).into(),
            };
            rows.push(("Addon", format!("{}: {text}", index + 1)));
        }
        if lookup.more > 0 {
            rows.push(("More addons", lookup.more.to_string()));
        }
    }
}

impl Reports {
    /// The newest play first.
    pub fn report(&self, machine: Option<&Machine>) -> Report {
        let now = Instant::now();
        let state = self.state();
        Report {
            sections: machine
                .map(Machine::section)
                .into_iter()
                .chain(
                    state
                        .attempts
                        .iter()
                        .rev()
                        .map(|attempt| attempt.section(now)),
                )
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.state().attempts.is_empty()
    }
}

impl Report {
    pub fn text(&self) -> String {
        let mut text = String::from("Panorama playback report\n");
        for section in &self.sections {
            text.push_str(&format!("\n{}\n", section.title));
            for (label, value) in &section.rows {
                text.push_str(&format!("{label}: {value}\n"));
            }
        }
        text
    }
}
