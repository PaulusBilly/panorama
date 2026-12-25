//! How much this computer is asked to do. One device-local policy decides rendering, buffers,
//! artwork memory, previews and which source is recommended.
//!
//! An explicit choice is fixed: nothing measured changes it. Automatic starts from what the
//! system reports, then backs off when memory runs low or frames are dropped. What the system
//! does not report stays unknown, and an unknown never raises the profile or counts as support.
//! Evidence lasts until Panorama closes or the choice changes.
use crate::playback::{
    output::Video,
    picture::Setup,
    traits::{Codec, Traits},
};
use panorama_mpv::DroppedFrames;
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// Where what the graphics driver fails at is saved.
pub const FALLBACK_KEY: &str = "hardwareFallback";

/// How often memory is read.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Choice {
    #[default]
    Automatic,
    Compatibility,
    Balanced,
    High,
}

impl Choice {
    pub const ALL: [Self; 4] = [
        Self::Automatic,
        Self::Compatibility,
        Self::Balanced,
        Self::High,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Compatibility => Profile::Compatibility.label(),
            Self::Balanced => Profile::Balanced.label(),
            Self::High => Profile::High.label(),
        }
    }

    fn profile(self) -> Option<Profile> {
        match self {
            Self::Automatic => None,
            Self::Compatibility => Some(Profile::Compatibility),
            Self::Balanced => Some(Profile::Balanced),
            Self::High => Some(Profile::High),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Profile {
    Compatibility,
    #[default]
    Balanced,
    High,
}

impl Profile {
    pub fn label(self) -> &'static str {
        match self {
            Self::Compatibility => "Compatibility",
            Self::Balanced => "Balanced",
            Self::High => "High performance",
        }
    }

    fn lighter(self) -> Self {
        match self {
            Self::High => Self::Balanced,
            _ => Self::Compatibility,
        }
    }
}

/// mpv's two GPU renderers. Both draw through the same graphics API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    GpuNext,
    Gpu,
}

impl Renderer {
    pub fn mpv(self) -> &'static str {
        match self {
            Self::GpuNext => "gpu-next",
            Self::Gpu => "gpu",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::GpuNext => Self::Gpu,
            Self::Gpu => Self::GpuNext,
        }
    }
}

/// How much work goes into drawing a frame, lightest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Detail {
    /// The least there is, for Compatibility and a computer that dropped frames.
    Fast,
    /// Sharp scaling a GPU without memory of its own keeps up with.
    Integrated,
    Standard,
    /// And each HDR frame's brightness is measured, for films whose metadata leaves it out.
    Measured,
    /// And debanding.
    Fine,
    /// And the costliest upscaling.
    Sharp,
}

/// What the system says about the computer. `None` is "not reported", never "no".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    /// Logical processors.
    pub cores: Option<usize>,
    pub memory_bytes: Option<u64>,
    pub gpu: Option<Gpu>,
    pub decoders: Decoders,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub name: String,
    pub driver: Option<String>,
    pub shared_limit: Option<u64>,
    /// Video memory of its own. An integrated GPU has little and borrows the computer's.
    pub dedicated: Option<u64>,
    /// Windows draws on the CPU: there is no graphics driver.
    pub software: bool,
    /// Below Direct3D feature level 11.
    pub old: bool,
}

impl Gpu {
    /// Whether it reports enough memory of its own to be more than an integrated GPU.
    fn discrete(&self) -> bool {
        self.dedicated.is_some_and(|bytes| bytes >= GIB)
    }
}

/// Video formats the GPU says it decodes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Decoders {
    pub h264: Option<bool>,
    pub hevc: Option<bool>,
    pub hevc_10bit: Option<bool>,
    pub vp9: Option<bool>,
    pub av1: Option<bool>,
}

impl Decoders {
    /// With hardware decoding switched off nothing is decoded by the GPU, whatever it can do.
    const OFF: Self = Self {
        h264: Some(false),
        hevc: Some(false),
        hevc_10bit: Some(false),
        vp9: Some(false),
        av1: Some(false),
    };

    /// Whether the GPU decodes this format; `None` when that can't be told.
    pub fn decodes(&self, codec: Codec, ten_bit: Option<bool>) -> Option<bool> {
        match (codec, ten_bit) {
            (Codec::H264, Some(true)) => Some(false),
            (Codec::H264, _) => self.h264,
            (Codec::Hevc, Some(false)) => self.hevc,
            (Codec::Hevc, Some(true)) => self.hevc_10bit,
            // Bit depth unknown: only certain when both answers agree.
            (Codec::Hevc, None) if self.hevc == self.hevc_10bit => self.hevc,
            (Codec::Hevc, None) => None,
            (Codec::Vp9, Some(true)) if self.vp9 == Some(true) => None,
            (Codec::Vp9, _) => self.vp9,
            (Codec::Av1, _) => self.av1,
        }
    }

    /// The formats reported as supported, for Diagnostics; `None` when nothing was reported.
    pub fn summary(&self) -> Option<String> {
        let known = [
            ("H.264", self.h264),
            ("HEVC", self.hevc),
            ("HEVC 10-bit", self.hevc_10bit),
            ("VP9", self.vp9),
            ("AV1", self.av1),
        ];
        known.iter().any(|(_, support)| support.is_some()).then(|| {
            let names: Vec<_> = (known.iter())
                .filter(|(_, support)| *support == Some(true))
                .map(|(name, _)| *name)
                .collect();
            if names.is_empty() {
                "None".into()
            } else {
                names.join(", ")
            }
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    #[default]
    Normal,
    Elevated,
    Critical,
}

/// One reading of the system's memory, and of its screens where that is safe off the main thread.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub available_bytes: Option<u64>,
    pub pressure: Option<Pressure>,
    /// Every attached screen shows HDR, or none does; `None` when they differ.
    pub hdr: Option<bool>,
}

/// Pressure rises at once and falls only after a minute without it, so budgets don't flap.
#[derive(Clone, Copy, Debug, Default)]
struct Gauge {
    level: Pressure,
    calm: u32,
}

impl Gauge {
    const CALM: u32 = 12;

    /// A failed reading is no evidence either way.
    fn read(&mut self, reading: Option<Pressure>) {
        let Some(reading) = reading else { return };
        if reading >= self.level {
            *self = Self {
                level: reading,
                calm: 0,
            };
            return;
        }
        self.calm += 1;
        if self.calm >= Self::CALM {
            *self = Self {
                level: reading,
                calm: 0,
            };
        }
    }
}

/// Why this profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Chosen,
    Unknown,
    SoftwareGraphics,
    OldGraphics,
    LittleMemory,
    FewCores,
    NoVideoDecoder,
    Typical,
    Capable,
    DroppedFrames,
}

impl Reason {
    pub fn text(self) -> &'static str {
        match self {
            Self::Chosen => "Chosen in Playback settings.",
            Self::Unknown => "This computer doesn’t report enough to tell.",
            Self::SoftwareGraphics => "No graphics driver is installed.",
            Self::OldGraphics => "The graphics card predates Direct3D 11.",
            Self::LittleMemory => "This computer has less than 6 GB of memory.",
            Self::FewCores => "This computer has two processor cores or fewer.",
            Self::NoVideoDecoder => "The graphics card doesn’t decode H.264 video.",
            Self::Typical => "Suits this computer’s memory, processor and graphics.",
            Self::Capable => {
                "This computer has plenty of memory and decodes H.264 and HEVC in hardware."
            }
            Self::DroppedFrames => "A recent video couldn’t be drawn in time.",
        }
    }
}

/// What Automatic makes of the computer alone.
fn rate(device: &Device) -> (Profile, Reason) {
    use Profile::*;
    let gpu = device.gpu.as_ref();
    if gpu.is_some_and(|gpu| gpu.software) {
        return (Compatibility, Reason::SoftwareGraphics);
    }
    if gpu.is_some_and(|gpu| gpu.old) {
        return (Compatibility, Reason::OldGraphics);
    }
    // Firmware keeps some for itself, so "6 GB" reads as a little less.
    if device
        .memory_bytes
        .is_some_and(|bytes| bytes < 11 * GIB / 2)
    {
        return (Compatibility, Reason::LittleMemory);
    }
    if device.cores.is_some_and(|cores| cores <= 2) {
        return (Compatibility, Reason::FewCores);
    }
    if device.decoders.h264 == Some(false) {
        return (Compatibility, Reason::NoVideoDecoder);
    }
    let (Some(_), Some(memory), Some(cores), Some(_)) =
        (gpu, device.memory_bytes, device.cores, device.decoders.h264)
    else {
        return (Balanced, Reason::Unknown);
    };
    if memory >= 15 * GIB && cores >= 8 && device.decoders.hevc == Some(true) {
        (High, Reason::Capable)
    } else {
        (Balanced, Reason::Typical)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Rendering and recommended sources.
    pub profile: Profile,
    /// Buffers, artwork and speculative work; below `profile` while memory is low.
    pub budget: Profile,
    pub trailers: bool,
    pub reason: Reason,
}

fn decide(choice: Choice, device: &Device, pressure: Pressure, slow_draws: u8) -> Decision {
    if let Some(profile) = choice.profile() {
        return Decision {
            profile,
            budget: profile,
            trailers: profile != Profile::Compatibility,
            reason: Reason::Chosen,
        };
    }
    let (mut profile, mut reason) = rate(device);
    // A trailer is copied through memory at 1080p for every frame. Windows integrated GPUs report
    // under 1 GiB of dedicated memory and have the least to spare for it; Macs leave `dedicated`
    // as `None` (unified memory with hardware decode) and keep trailers on.
    let integrated_gpu = device
        .gpu
        .as_ref()
        .is_some_and(|gpu| gpu.dedicated.is_some_and(|bytes| bytes < GIB));
    for _ in 0..slow_draws {
        if profile != Profile::Compatibility {
            (profile, reason) = (profile.lighter(), Reason::DroppedFrames);
        }
    }
    Decision {
        profile,
        budget: match pressure {
            Pressure::Normal => profile,
            Pressure::Elevated => profile.lighter(),
            Pressure::Critical => Profile::Compatibility,
        },
        trailers: match profile {
            Profile::Compatibility => false,
            Profile::Balanced => !integrated_gpu && pressure != Pressure::Critical,
            Profile::High => pressure != Pressure::Critical,
        },
        reason,
    }
}

/// How much is fetched ahead of a click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hover {
    /// Only what is on screen.
    Off,
    /// The film under the pointer.
    Film,
    /// And its neighbours' artwork while nothing plays.
    Neighbours,
}

impl Decision {
    /// The most mpv may buffer ahead in memory.
    pub fn video_buffer(self) -> u64 {
        MIB * match self.budget {
            Profile::Compatibility => 64,
            Profile::Balanced => 128,
            Profile::High => 256,
        }
    }

    /// Decoded pictures kept once they leave the screen.
    pub fn artwork(self) -> usize {
        MIB as usize
            * match self.budget {
                Profile::Compatibility => 64,
                Profile::Balanced => 128,
                Profile::High => 256,
            }
    }

    /// The same while the window has been out of sight for a while. Automatic gives most of it
    /// back; a chosen profile keeps its amount.
    pub fn artwork_away(self) -> usize {
        match self.reason {
            Reason::Chosen => self.artwork(),
            _ => self.artwork().min(64 * MIB as usize),
        }
    }

    pub fn hover(self) -> Hover {
        match self.budget {
            Profile::Compatibility => Hover::Off,
            Profile::Balanced => Hover::Film,
            Profile::High => Hover::Neighbours,
        }
    }
}

/// What the recommendation knows about this computer. The default knows nothing, and ranks
/// sources by reliability and resolution alone.
#[derive(Clone, Debug, Default)]
pub struct Taste {
    pub profile: Profile,
    pub decoders: Decoders,
    pub hdr: Option<bool>,
    /// Sources that dropped frames here.
    pub strained: Vec<Traits>,
    /// How long the video plays, which tells a source's bitrate from its size.
    pub seconds: Option<f64>,
    /// Mbps the connection was recently measured to sustain, with some to spare.
    pub budget: Option<f64>,
    /// The older renderer stands in for one that failed. It can't draw Dolby Vision that has no
    /// HDR10 underneath.
    pub legacy_renderer: bool,
    /// What the user asked for.
    pub sources: crate::playback::source_prefs::SourcePrefs,
}

/// Which half of playback fell behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Decoding,
    Drawing,
}

/// Watches dropped frames over half a minute of steady playback. A stall, seek, pause or hidden
/// window starts it over, so only a computer that can't keep up is caught.
#[derive(Debug, Default)]
pub struct Smoothness(Option<(Instant, u64, u64)>);

impl Smoothness {
    const WINDOW: Duration = Duration::from_secs(30);
    const TOO_MANY: f64 = 0.05;

    /// The half that dropped more than a twentieth of the frames, once per window. Without a
    /// frame rate or both counters there is nothing to judge.
    pub fn observe(
        &mut self,
        now: Instant,
        dropped: DroppedFrames,
        fps: Option<f64>,
        steady: bool,
    ) -> Option<Stage> {
        let (Some(output), Some(decoder), Some(fps), true) = (
            dropped.output,
            dropped.decoder,
            fps.filter(|fps| fps.is_finite() && *fps > 1.0),
            steady,
        ) else {
            self.0 = None;
            return None;
        };
        let (since, first_output, first_decoder) = *self.0.get_or_insert((now, output, decoder));
        let (Some(drawn_late), Some(skipped)) = (
            output.checked_sub(first_output),
            decoder.checked_sub(first_decoder),
        ) else {
            // The counters started over with a new file.
            self.0 = None;
            return None;
        };
        let elapsed = now.duration_since(since);
        if elapsed < Self::WINDOW {
            return None;
        }
        self.0 = Some((now, output, decoder));
        let frames = fps * elapsed.as_secs_f64();
        ((drawn_late + skipped) as f64 >= frames * Self::TOO_MANY).then_some(
            if drawn_late > skipped {
                Stage::Drawing
            } else {
                Stage::Decoding
            },
        )
    }
}

/// What failed on this graphics card with this driver, kept so the next launch doesn't fail the
/// same way first. Another card or driver may do better, so it counts for these alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Fallback {
    adapter: String,
    driver: String,
    /// GPU Next couldn't draw.
    renderer: bool,
    /// The hardware decoder showed nothing.
    software: bool,
}

/// What Settings shows.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub choice: Choice,
    pub decision: Decision,
    pub pressure: Pressure,
    pub device: Device,
    pub available_bytes: Option<u64>,
    pub hdr: Option<bool>,
    /// The renderer that failed and was replaced.
    pub replaced: Option<Renderer>,
    /// Hardware decoding failed here and software stands in for it.
    pub software: bool,
}

struct Live {
    choice: Choice,
    hardware: bool,
    device: Device,
    sample: Sample,
    gauge: Gauge,
    slow_draws: u8,
    strained: Vec<Traits>,
    failed: Option<Renderer>,
    software: bool,
    /// The graphics card and its driver, once known.
    adapter: Option<(String, String)>,
    /// The fallback as last saved.
    saved: Option<Fallback>,
}

impl Live {
    fn decision(&self) -> Decision {
        decide(self.choice, &self.device, self.gauge.level, self.slow_draws)
    }

    /// What drawing costs follows the graphics card, while buffers and artwork still follow the
    /// rest of the computer. Only Windows reports memory of the card's own.
    fn detail(&self, output: Video) -> Detail {
        let gpu = self.device.gpu.as_ref();
        let dedicated = gpu.and_then(|gpu| gpu.dedicated);
        let discrete = gpu.is_some_and(Gpu::discrete);
        match self.decision().profile {
            Profile::Compatibility => Detail::Fast,
            _ if self.choice == Choice::Automatic && dedicated.is_some() && !discrete => {
                if self.slow_draws > 0 {
                    Detail::Fast
                } else {
                    Detail::Integrated
                }
            }
            Profile::High if discrete => Detail::Sharp,
            Profile::High => Detail::Fine,
            // Sent to the screen as HDR, a film keeps its own brightness.
            Profile::Balanced if discrete && self.slow_draws == 0 && output != Video::Hdr => {
                Detail::Measured
            }
            Profile::Balanced => Detail::Standard,
        }
    }
}

/// The policy in force, shared by the interface and the player.
#[derive(Clone)]
pub struct Current(Arc<Mutex<Live>>);

impl Default for Current {
    fn default() -> Self {
        Self::new(Choice::Automatic, true)
    }
}

impl Current {
    pub fn new(choice: Choice, hardware: bool) -> Self {
        Self(Arc::new(Mutex::new(Live {
            choice,
            hardware,
            device: Device::default(),
            sample: Sample::default(),
            gauge: Gauge::default(),
            slow_draws: 0,
            strained: vec![],
            failed: None,
            software: false,
            adapter: None,
            saved: None,
        })))
    }

    /// The profile's name, without waiting: a panic may already hold the lock.
    pub(crate) fn tier(&self) -> Option<&'static str> {
        let live = self.0.try_lock().ok()?;
        Some(live.decision().profile.label())
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Follows the saved settings. A new choice starts without the old one's evidence.
    pub fn choose(&self, choice: Choice, hardware: bool) {
        let mut live = self.live();
        if live.choice != choice {
            live.choice = choice;
            live.slow_draws = 0;
            live.strained.clear();
            live.failed = None;
            live.software = false;
        }
        // Turning hardware decoding off and on again asks for another try.
        if live.hardware != hardware {
            live.software = false;
        }
        live.hardware = hardware;
    }

    /// Applies what was saved until `detected` tells whether it is about this computer as it is
    /// now, so a film started right away already draws.
    pub fn restore_fallback(&self, bytes: Option<&[u8]>) {
        let saved: Option<Fallback> = bytes
            .and_then(|bytes| serde_json::from_slice(bytes).ok())
            .flatten();
        let mut live = self.live();
        if let Some(saved) = &saved {
            live.failed = saved.renderer.then_some(Renderer::GpuNext);
            live.software = saved.software;
        }
        live.saved = saved;
    }

    /// `system` is the system's version, which stands for the driver's where drivers come with
    /// the system.
    pub fn detected(&self, device: Device, system: Option<String>) {
        let mut live = self.live();
        live.adapter = (device.gpu.as_ref())
            .and_then(|gpu| Some((gpu.name.clone(), gpu.driver.clone().or(system)?)));
        live.device = device;
        let ours = match (&live.saved, &live.adapter) {
            (Some(saved), Some((adapter, driver))) => {
                (&saved.adapter, &saved.driver) == (adapter, driver)
            }
            (Some(_), None) => false,
            (None, _) => true,
        };
        if !ours {
            live.failed = None;
            live.software = false;
        }
    }

    /// What to save when the fallback changed since it last was. Nothing is saved for a card or
    /// driver that can't be told from another.
    pub fn unsaved_fallback(&self) -> Option<Vec<u8>> {
        let mut live = self.live();
        let (adapter, driver) = live.adapter.clone()?;
        let renderer = live.failed == Some(Renderer::GpuNext);
        let wanted = (renderer || live.software).then_some(Fallback {
            adapter,
            driver,
            renderer,
            software: live.software,
        });
        if wanted == live.saved {
            return None;
        }
        let bytes = serde_json::to_vec(&wanted).ok()?;
        live.saved = wanted;
        Some(bytes)
    }

    pub fn sampled(&self, sample: Sample) {
        let mut live = self.live();
        live.sample = sample;
        live.gauge.read(sample.pressure);
    }

    pub fn decision(&self) -> Decision {
        self.live().decision()
    }

    pub fn view(&self) -> View {
        let live = self.live();
        View {
            choice: live.choice,
            decision: live.decision(),
            pressure: live.gauge.level,
            device: live.device.clone(),
            available_bytes: live.sample.available_bytes,
            hdr: live.sample.hdr,
            replaced: live.failed,
            software: live.software,
        }
    }

    /// How the next player draws, and how much work it puts into it. GPU Next draws in every
    /// profile: the older renderer turns some Dolby Vision purple and green, so it only stands
    /// in for a GPU Next that failed.
    pub fn setup(&self, output: Video) -> (Setup, Detail) {
        let live = self.live();
        let setup = Setup {
            renderer: if live.failed == Some(Renderer::GpuNext) {
                Renderer::Gpu
            } else {
                Renderer::GpuNext
            },
            hardware: live.hardware && !live.software,
        };
        (setup, live.detail(output))
    }

    /// What to recommend, given the output the user chose.
    pub fn taste(&self, output: Video) -> Taste {
        let live = self.live();
        Taste {
            seconds: None,
            budget: None,
            legacy_renderer: live.failed == Some(Renderer::GpuNext),
            sources: Default::default(),
            profile: live.decision().profile,
            decoders: if live.hardware && !live.software {
                live.device.decoders
            } else {
                Decoders::OFF
            },
            // Mapped to SDR, an HDR source gains nothing from an HDR screen.
            hdr: if output == Video::Sdr {
                Some(false)
            } else {
                live.sample.hdr
            },
            strained: if live.choice == Choice::Automatic {
                live.strained.clone()
            } else {
                vec![]
            },
        }
    }

    /// A source dropped frames. Slow drawing also calls for lighter rendering; slow decoding
    /// is the source's own cost, which lighter rendering wouldn't change.
    pub fn strained(&self, stage: Stage, source: Traits) {
        let mut live = self.live();
        if live.choice != Choice::Automatic {
            return;
        }
        if stage == Stage::Drawing {
            live.slow_draws = (live.slow_draws + 1).min(2);
        }
        if !live.strained.contains(&source) && live.strained.len() < 8 {
            live.strained.push(source);
        }
    }

    /// `failed` could not draw and the other renderer then could.
    pub fn renderer_failed(&self, failed: Renderer) {
        self.live().failed = Some(failed);
    }

    /// Hardware decoding showed nothing and software decoding then did.
    pub fn decoder_hung(&self) {
        self.live().software = true;
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[allow(unsafe_code)]
mod native;
#[cfg(any(windows, target_os = "macos"))]
pub use native::{detect, sample, system_version};

#[cfg(not(any(windows, target_os = "macos")))]
pub fn detect() -> Device {
    Device {
        cores: cores(),
        ..Default::default()
    }
}
#[cfg(not(any(windows, target_os = "macos")))]
pub fn system_version() -> Option<String> {
    None
}
#[cfg(not(any(windows, target_os = "macos")))]
pub fn sample() -> Sample {
    Sample::default()
}

fn cores() -> Option<usize> {
    std::thread::available_parallelism().ok().map(Into::into)
}

#[cfg(test)]
mod tests;
