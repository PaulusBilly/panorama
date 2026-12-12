use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Device {
    pub primary: Audio,
    pub secondary: Audio,
    pub quit_on_close: bool,
    pub vlc: bool,
    pub cache_seconds: u32,
    pub pause_wait: u32,
}
impl Default for Device {
    fn default() -> Self {
        Self {
            primary: Audio::Auto,
            secondary: Audio::Auto,
            quit_on_close: true,
            vlc: false,
            cache_seconds: 60,
            pause_wait: 5,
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

    pub fn mpv(self) -> Vec<(String, String)> {
        let mut options = vec![
            (
                "cache-secs".into(),
                self.cache_seconds.clamp(15, 300).to_string(),
            ),
            (
                "cache-pause-wait".into(),
                self.pause_wait.clamp(1, 10).to_string(),
            ),
        ];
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
