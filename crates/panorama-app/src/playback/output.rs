//! Audio and video output settings, as mpv properties.
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Store key (under `pref:`) of the persisted settings.
pub const KEY: &str = "playbackSettings";
/// The system default output, mpv's `auto` device.
pub const DEFAULT_DEVICE: &str = "auto";
/// Codecs a receiver can take undecoded, by mpv's name and the name on its box. libmpv can't
/// tell which ones it takes, so the viewer says.
pub const RECEIVER_CODECS: [(&str, &str); 5] = [
    ("ac3", "Dolby Digital"),
    ("eac3", "Dolby Digital Plus"),
    ("truehd", "Dolby TrueHD"),
    ("dts", "DTS"),
    ("dts-hd", "DTS-HD"),
];

/// Decoded channel layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channels {
    /// Whatever the output supports.
    Auto,
    /// Two channels.
    Stereo,
    /// 5.1.
    Surround51,
    /// 7.1.
    Surround71,
}

impl Channels {
    /// The select items in display order.
    pub const ALL: [Self; 4] = [Self::Auto, Self::Stereo, Self::Surround51, Self::Surround71];

    /// The label and stored name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Stereo => "stereo",
            Self::Surround51 => "5.1",
            Self::Surround71 => "7.1",
        }
    }

    /// The select label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Stereo => "Stereo",
            Self::Surround51 => "5.1",
            Self::Surround71 => "7.1",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.name() == value)
    }
}

/// Video output colour handling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Video {
    /// Use the renderer and display defaults.
    Auto,
    /// Map to SDR (BT.709 / BT.1886).
    Sdr,
    /// Request source colour signalling even when display detection is unavailable.
    Hdr,
}

impl Video {
    /// The select items in display order.
    pub const ALL: [Self; 3] = [Self::Auto, Self::Sdr, Self::Hdr];

    /// The stored name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Sdr => "sdr",
            Self::Hdr => "hdr",
        }
    }

    /// The select label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::Sdr => "SDR compatibility",
            Self::Hdr => "Native HDR",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.name() == value)
    }
}

/// The persisted playback settings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaybackSettings {
    /// The mpv `audio-device` name, or [`DEFAULT_DEVICE`].
    pub device: String,
    /// Decoded channel layout.
    pub channels: Channels,
    /// Video colour handling.
    pub video: Video,
    /// Devices whose receiver passthrough the user turned on.
    pub receivers: Vec<String>,
    /// The codecs each receiver takes; one that isn't here takes them all.
    pub receiver_codecs: BTreeMap<String, Vec<String>>,
    /// Night mode and volume boost.
    pub sound: Sound,
    /// Fill in the missing lines of interlaced video.
    pub deinterlace: bool,
    /// Correct colours by the monitor's own profile. Windows only, and never on an HDR screen.
    pub icc_profile_auto: bool,
    /// Pace playback by the screen instead of the sound. Only alone and without passthrough: a
    /// party keeps everyone on one clock, and undecoded sound can't be stretched.
    pub display_resample: bool,
}

/// What the viewer hears, beyond where it plays: neither applies under passthrough, where the
/// receiver decodes the audio.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Sound {
    /// Even out quiet dialogue and loud scenes.
    pub night: bool,
    /// Everything 6 dB louder, held below clipping.
    pub boost: bool,
}

impl Default for PlaybackSettings {
    fn default() -> Self {
        Self {
            device: DEFAULT_DEVICE.into(),
            channels: Channels::Auto,
            video: Video::Auto,
            receivers: vec![],
            receiver_codecs: BTreeMap::new(),
            sound: Sound::default(),
            deinterlace: true,
            icc_profile_auto: false,
            display_resample: false,
        }
    }
}

impl PlaybackSettings {
    /// Parse stored bytes; anything malformed is the defaults, as the controller's constructor.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
            return Self::default();
        };
        let text = |name: &str| value.get(name).and_then(Value::as_str);
        let (Some(device), Some(channels), Some(video), Some(receivers)) = (
            text("device").filter(|device| device.len() <= 4096),
            text("channels").and_then(Channels::parse),
            text("video").and_then(Video::parse),
            value.get("receivers").and_then(Value::as_array),
        ) else {
            return Self::default();
        };
        let receivers: Option<Vec<String>> = receivers
            .iter()
            .map(|entry| {
                entry
                    .as_str()
                    .filter(|name| *name != DEFAULT_DEVICE && name.len() <= 4096)
                    .map(str::to_owned)
            })
            .collect();
        // Added later than the rest: settings saved before them keep the rest.
        let set = |name: &str| value.get(name).and_then(Value::as_bool);
        let flag = |name: &str| set(name).unwrap_or(false);
        let sound = Sound {
            night: flag("night"),
            boost: flag("boost"),
        };
        let receiver_codecs = (value.get("receiverCodecs").and_then(Value::as_object))
            .into_iter()
            .flatten()
            .take(MAX_RECEIVERS)
            .filter_map(|(device, codecs)| {
                let codecs = codecs.as_array()?;
                let taken = known_codecs(|codec| codecs.iter().any(|item| item == codec));
                (!taken.is_empty()).then(|| (device.clone(), taken))
            })
            .collect();
        match receivers {
            Some(receivers) if receivers.len() <= MAX_RECEIVERS => Self {
                device: device.to_owned(),
                channels,
                video,
                receivers,
                receiver_codecs,
                sound,
                deinterlace: set("deinterlace").unwrap_or(true),
                icc_profile_auto: flag("iccProfileAuto"),
                display_resample: flag("displayResample"),
            },
            _ => Self::default(),
        }
    }

    /// The persisted JSON.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "device": self.device,
            "channels": self.channels.name(),
            "video": self.video.name(),
            "receivers": self.receivers,
            "receiverCodecs": self.receiver_codecs,
            "night": self.sound.night,
            "boost": self.sound.boost,
            "deinterlace": self.deinterlace,
            "iccProfileAuto": self.icc_profile_auto,
            "displayResample": self.display_resample,
        }))
        .unwrap_or_default()
    }

    /// Whether the user turned passthrough on for the current device.
    pub fn passthrough(&self) -> bool {
        self.passthrough_available() && self.receivers.contains(&self.device)
    }

    /// The system default can turn into any device, so only a named one can be a receiver.
    pub fn passthrough_available(&self) -> bool {
        self.device != DEFAULT_DEVICE
    }

    /// Whether the current device's receiver takes `codec`, passthrough on or not.
    pub fn receiver_takes(&self, codec: &str) -> bool {
        (self.receiver_codecs.get(&self.device))
            .is_none_or(|codecs| codecs.iter().any(|item| item == codec))
    }

    /// The codecs left for the receiver to decode, as `audio-spdif` takes them.
    fn encoded(&self) -> String {
        if self.passthrough() {
            known_codecs(|codec| self.receiver_takes(codec)).join(",")
        } else {
            String::new()
        }
    }
}

/// More receivers than anyone has; a longer list is not one Panorama wrote.
const MAX_RECEIVERS: usize = 100;

/// The codecs `taken` keeps, in the order they are listed.
fn known_codecs(taken: impl Fn(&str) -> bool) -> Vec<String> {
    (RECEIVER_CODECS.iter())
        .filter(|(codec, _)| taken(codec))
        .map(|(codec, _)| (*codec).to_owned())
        .collect()
}

/// What decides whether some settings apply just now.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Situation {
    /// Nobody watches along.
    pub solo: bool,
    /// Every screen shows HDR, or none does; `None` when they differ or can't be told.
    pub hdr: Option<bool>,
}

/// An audio output device mpv reported.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Device {
    /// The `audio-device` value.
    pub name: String,
    /// The label shown in the select.
    pub label: String,
}

/// The devices the select offers: the system default first, then every named output.
pub fn select_devices(reported: &[Device]) -> Vec<Device> {
    let mut devices = vec![Device {
        name: DEFAULT_DEVICE.into(),
        label: "System default".into(),
    }];
    devices.extend(
        reported
            .iter()
            .filter(|device| device.name != DEFAULT_DEVICE)
            .map(|device| Device {
                label: if device.label.is_empty() {
                    "Audio output".into()
                } else {
                    device.label.clone()
                },
                ..device.clone()
            }),
    );
    devices
}

/// The mpv properties for these settings, in the order the controller applies them.
pub fn properties(
    settings: &PlaybackSettings,
    hint_supported: bool,
    now: Situation,
) -> Vec<(&'static str, String)> {
    let text = |value: &str| value.to_owned();
    let switch = |on: bool, yes: &str, no: &str| text(if on { yes } else { no });
    let encoded = settings.encoded();
    let resample = settings.display_resample && now.solo && encoded.is_empty();
    let icc = cfg!(windows) && monitor_profile(settings, now);
    let sdr = settings.video == Video::Sdr;
    let mut properties = vec![
        ("audio-spdif", text("")),
        ("audio-device", text(&settings.device)),
        (
            "audio-channels",
            text(match settings.channels {
                Channels::Auto => "auto-safe",
                channels => channels.name(),
            }),
        ),
        ("audio-spdif", encoded),
        ("target-prim", text(if sdr { "bt.709" } else { "auto" })),
        ("target-trc", text(if sdr { "bt.1886" } else { "auto" })),
    ];
    // The controller sets the hint only for the d3d11 and macvk renderers.
    if hint_supported {
        properties.insert(
            4,
            (
                "target-colorspace-hint",
                text(match settings.video {
                    Video::Auto => "auto",
                    Video::Sdr => "no",
                    Video::Hdr => "yes",
                }),
            ),
        );
        // macvk uses source-dynamic at startup. D3D11 defaults to the display target, which
        // must be restored after leaving native HDR. That sends the film's own metadata once:
        // new metadata for every scene makes some Windows screens flicker or dim.
        properties.push((
            "target-colorspace-hint-mode",
            text(if cfg!(target_os = "macos") {
                "source-dynamic"
            } else if settings.video == Video::Hdr {
                "source"
            } else {
                "target"
            }),
        ));
    }
    properties.extend([
        ("deinterlace", switch(settings.deinterlace, "auto", "no")),
        ("icc-profile-auto", switch(icc, "yes", "no")),
        ("video-sync", switch(resample, "display-resample", "audio")),
    ]);
    properties
}

/// Whether the monitor's own profile applies. It describes the screen in SDR: in HDR, Windows
/// maps even an SDR picture itself, and would have it corrected twice.
fn monitor_profile(settings: &PlaybackSettings, now: Situation) -> bool {
    settings.icc_profile_auto && settings.video != Video::Hdr && now.hdr == Some(false)
}

/// Whether a player set up in the situation `was` needs other properties `now`.
pub fn outdated(settings: &PlaybackSettings, was: Situation, now: Situation) -> bool {
    was != now
        && properties(settings, HINT_SUPPORTED, was) != properties(settings, HINT_SUPPORTED, now)
}

/// What one player was last given.
#[derive(Default)]
pub struct Applied(BTreeMap<&'static str, String>);

impl Applied {
    /// Those of `properties` that change something, in order. Setting any of the audio ones
    /// reopens the output, and a receiver goes silent while it finds the stream again, so
    /// passthrough only steps aside when the device, the layout or its codecs change.
    pub fn changes(
        &mut self,
        properties: &[(&'static str, String)],
    ) -> Vec<(&'static str, String)> {
        let routes = |name: &str| matches!(name, "audio-device" | "audio-channels" | "audio-spdif");
        let rerouted = properties.iter().any(|(name, _)| {
            let wanted = properties.iter().rfind(|(other, _)| other == name);
            routes(name) && wanted.map(|(_, value)| value) != self.0.get(name)
        });
        properties
            .iter()
            .filter(|(name, value)| {
                (rerouted || !routes(name))
                    && self.0.insert(*name, value.clone()).as_ref() != Some(value)
            })
            .cloned()
            .collect()
    }
}

/// Both D3D11 and macvk support swapchain colour signalling.
pub const HINT_SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

/// Settings against the devices now present: a saved device that vanished falls back to the
/// system default with a notice (`poll`/`initialize` in the controller).
pub fn reconcile(settings: &mut PlaybackSettings, devices: &[Device]) -> Option<&'static str> {
    if settings.device != DEFAULT_DEVICE
        && !devices.iter().any(|device| device.name == settings.device)
    {
        settings.device = DEFAULT_DEVICE.into();
        return Some("Audio output disconnected. Using system default with decoded audio.");
    }
    None
}

/// Apply the user's choice of device: passthrough follows what was remembered for it.
pub fn with_device(settings: &PlaybackSettings, device: &str) -> PlaybackSettings {
    PlaybackSettings {
        device: device.to_owned(),
        ..settings.clone()
    }
}

/// Turn passthrough on or off for the current device.
pub fn with_passthrough(settings: &PlaybackSettings, on: bool) -> PlaybackSettings {
    let mut next = settings.clone();
    next.receivers.retain(|name| *name != settings.device);
    if on && settings.device != DEFAULT_DEVICE {
        next.receivers.push(settings.device.clone());
    }
    next
}

/// Say whether the current device's receiver takes `codec`. One that takes none is off, and
/// starts over with all of them.
pub fn with_codec(settings: &PlaybackSettings, codec: &str, on: bool) -> PlaybackSettings {
    if !settings.passthrough() {
        return settings.clone();
    }
    let taken = known_codecs(|item| {
        if item == codec {
            on
        } else {
            settings.receiver_takes(item)
        }
    });
    let mut next = settings.clone();
    if taken.is_empty() {
        next.receiver_codecs.remove(&settings.device);
        return with_passthrough(&next, false);
    }
    next.receiver_codecs.insert(settings.device.clone(), taken);
    next
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;
