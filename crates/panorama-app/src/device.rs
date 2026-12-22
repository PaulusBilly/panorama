use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Audio {
    #[default]
    Auto,
    English,
    Indonesian,
    Japanese,
    Korean,
    Chinese,
    Spanish,
    French,
    German,
    Hindi,
}

impl Audio {
    pub const ALL: [Self; 10] = [
        Self::Auto,
        Self::English,
        Self::Indonesian,
        Self::Japanese,
        Self::Korean,
        Self::Chinese,
        Self::Spanish,
        Self::French,
        Self::German,
        Self::Hindi,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::English => "English",
            Self::Indonesian => "Indonesian",
            Self::Japanese => "Japanese",
            Self::Korean => "Korean",
            Self::Chinese => "Chinese",
            Self::Spanish => "Spanish",
            Self::French => "French",
            Self::German => "German",
            Self::Hindi => "Hindi",
        }
    }
    fn codes(self) -> &'static str {
        match self {
            Self::Auto => "",
            Self::English => "en,eng",
            Self::Indonesian => "id,ind",
            Self::Japanese => "ja,jpn",
            Self::Korean => "ko,kor",
            Self::Chinese => "zh,zho,chi",
            Self::Spanish => "es,spa",
            Self::French => "fr,fra,fre",
            Self::German => "de,deu,ger",
            Self::Hindi => "hi,hin",
        }
    }
}

/// Seconds of video to wait for after a stall, unless chosen. Longer than one 2 MiB request at
/// ordinary bitrates, so a link that only just keeps up doesn't stop again at once.
pub const RESUME_SECONDS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Stored")]
pub struct Device {
    pub primary: Audio,
    pub secondary: Audio,
    pub quit_on_close: bool,
    pub vlc: bool,
    pub cache_seconds: u32,
    #[serde(rename = "resume_seconds")]
    pub pause_wait: u32,
}

/// As saved. Until 0.4.3 the wait was `pause_wait`, always written, with 5 as its default.
#[derive(Deserialize)]
#[serde(default)]
struct Stored {
    primary: Audio,
    secondary: Audio,
    quit_on_close: bool,
    vlc: bool,
    cache_seconds: u32,
    resume_seconds: Option<u32>,
    pause_wait: Option<u32>,
}
impl Default for Stored {
    fn default() -> Self {
        let device = Device::default();
        Self {
            primary: device.primary,
            secondary: device.secondary,
            quit_on_close: device.quit_on_close,
            vlc: device.vlc,
            cache_seconds: device.cache_seconds,
            resume_seconds: None,
            pause_wait: None,
        }
    }
}
impl From<Stored> for Device {
    fn from(stored: Stored) -> Self {
        Self {
            primary: stored.primary,
            secondary: stored.secondary,
            quit_on_close: stored.quit_on_close,
            vlc: stored.vlc,
            cache_seconds: stored.cache_seconds,
            pause_wait: stored
                .resume_seconds
                .or(stored.pause_wait.filter(|wait| *wait != 5))
                .unwrap_or(RESUME_SECONDS),
        }
    }
}
impl Default for Device {
    fn default() -> Self {
        Self {
            primary: Audio::Auto,
            secondary: Audio::Auto,
            quit_on_close: true,
            vlc: false,
            cache_seconds: 60,
            pause_wait: RESUME_SECONDS,
        }
    }
}
impl Device {
    /// Import only numeric options the embedded player exposes. Never pass raw lines to mpv.
    pub fn import(mut self, path: &std::path::Path) -> Option<Self> {
        use std::io::Read;
        let file = std::fs::File::open(path).ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut text = String::new();
        file.take(65537).read_to_string(&mut text).ok()?;
        if text.len() > 65536 {
            return None;
        }
        self.parse_config(&text).then_some(self)
    }

    fn parse_config(&mut self, text: &str) -> bool {
        let mut any = false;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let Some((name, value)) = line.split_once('=') else {
                return false;
            };
            let Ok(n) = value.trim().parse::<u32>() else {
                return false;
            };
            match name.trim() {
                "cache-secs" if (15..=300).contains(&n) => self.cache_seconds = n,
                "cache-pause-wait" if (1..=10).contains(&n) => self.pause_wait = n,
                _ => return false,
            }
            any = true;
        }
        any
    }

    /// Seconds of video to wait for after a stall.
    pub fn resume_wait(self) -> f64 {
        f64::from(self.pause_wait.clamp(1, 10))
    }

    /// And before the first picture, or after a seek.
    pub fn start_wait(self) -> f64 {
        self.resume_wait()
            .min(crate::playback::opening::START_SECONDS)
    }

    pub fn mpv(self) -> Vec<(String, String)> {
        let mut options = vec![(
            "cache-secs".into(),
            self.cache_seconds.clamp(15, 300).to_string(),
        )];
        if self.primary != Audio::Auto {
            let mut langs = self.primary.codes().to_owned();
            if self.secondary != Audio::Auto && self.secondary != self.primary {
                langs.push(',');
                langs.push_str(self.secondary.codes());
            }
            options.push(("alang".into(), langs));
        }
        options
    }
}

#[derive(Default)]
pub struct Current(std::sync::Mutex<Device>);
impl Current {
    pub fn new(device: Device) -> Self {
        Self(std::sync::Mutex::new(device))
    }
    pub fn get(&self) -> Device {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn set(&self, d: Device) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = d;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn import_accepts_only_bounded_playback_options() {
        let mut d = Device::default();
        assert!(d.parse_config("# buffer\ncache-secs = 80\ncache-pause-wait=4 # seconds"));
        assert_eq!((d.cache_seconds, d.pause_wait), (80, 4));
        for bad in [
            "",
            "cache-secs=301",
            "cache-pause-wait=0",
            "include=other.conf",
            "[profile]",
        ] {
            assert!(!d.parse_config(bad));
        }
    }
    #[test]
    fn a_saved_wait_survives_unless_it_was_the_old_default() {
        let read = |text: &str| serde_json::from_str::<Device>(text).unwrap();
        assert_eq!(read("{}"), Device::default());
        assert_eq!(read(r#"{"pause_wait":5}"#).pause_wait, RESUME_SECONDS);
        assert_eq!(read(r#"{"pause_wait":2,"vlc":true}"#).pause_wait, 2);
        // Five chosen from now on is kept.
        let five = Device {
            pause_wait: 5,
            ..Default::default()
        };
        assert_eq!(read(&serde_json::to_string(&five).unwrap()), five);
        assert_eq!((five.start_wait(), five.resume_wait()), (1.5, 5.0));
    }
    #[test]
    fn audio_fallback_follows_primary_and_player_options_are_allowed() {
        let mut d = Device {
            primary: Audio::Indonesian,
            secondary: Audio::English,
            ..Default::default()
        };
        assert!(d.mpv().contains(&("alang".into(), "id,ind,en,eng".into())));
        assert!(
            d.mpv()
                .iter()
                .all(|(k, _)| panorama_mpv::EXTRA_OPTIONS.contains(&k.as_str()))
        );
        d.primary = Audio::Auto;
        assert!(!d.mpv().iter().any(|(k, _)| k == "alang"));
    }
}
