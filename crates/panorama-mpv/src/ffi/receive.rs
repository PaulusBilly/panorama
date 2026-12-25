use super::{Client, Handle, nodes};
use crate::{
    EndReason, MpvError, PlayerEvent,
    events::{Node, Properties},
};
use std::{
    ffi::{c_char, c_int, c_void},
    time::Duration,
};

const PROPERTY_CHANGE: c_int = 22;

const OBSERVED: &[&str] = &[
    "time-pos",
    "duration",
    "eof-reached",
    "pause",
    "paused-for-cache",
    "cache-buffering-state",
    "demuxer-cache-state",
    "demuxer-cache-duration",
    "demuxer-cache-time",
    "cache-speed",
    "speed",
    "hwdec-current",
    "current-vo",
    "container-fps",
    "frame-drop-count",
    "decoder-frame-drop-count",
    "track-list",
    "chapter-list",
    "audio-device-list",
    "audio-params/channel-count",
    "audio-out-params/channel-count",
    // Keeps the tags `sub-text` drops, among them where a line goes.
    "sub-text/ass",
    "sub-start/full",
    "sub-end/full",
];

pub(super) fn observed(options: &crate::PlayerOptions) -> impl Iterator<Item = &'static str> {
    // Querying audio-device-list starts native hotplug monitoring even with ao=null.
    // A null sink has no hardware to select, including on headless Windows runners.
    let null_audio = options
        .extra
        .iter()
        .rev()
        .find(|(name, _)| name == "ao")
        .is_some_and(|(_, value)| value == "null");
    OBSERVED
        .iter()
        .copied()
        .filter(move |name| !null_audio || *name != "audio-device-list")
}

#[repr(C)]
pub(super) struct Event {
    pub(super) id: c_int,
    error: c_int,
    userdata: u64,
    pub(super) data: *const c_void,
}

#[repr(C)]
struct Property {
    name: *const c_char,
    format: c_int,
    data: *const c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
    playlist_entry_id: i64,
    playlist_insert_id: i64,
    playlist_insert_num_entries: c_int,
}

pub(crate) struct Received {
    pub events: Vec<PlayerEvent>,
    pub reply: bool,
    /// The userdata the replied request was queued with; 0 unless it was tagged.
    pub tag: u64,
    pub shutdown: bool,
}

impl Client {
    pub(crate) fn receive(&self, properties: &mut Properties, wait: Duration) -> Received {
        let mut result = Received {
            events: Vec::new(),
            reply: false,
            tag: 0,
            shutdown: false,
        };
        // A changed cache is reported once mpv has nothing more to say about it right now.
        let wait = if properties.cache_changed() {
            0.0
        } else {
            wait.as_secs_f64()
        };
        // SAFETY: Only the dedicated event thread waits on this live handle. Event
        // and nested payloads remain valid until its next wait and are copied here.
        unsafe {
            let Some(event) = (self.api.wait)(self.handle as Handle, wait).as_ref() else {
                return result;
            };
            if event.id != PROPERTY_CHANGE {
                result.events.extend(properties.cache_event());
            }
            result.reply = matches!(event.id, 4 | 5);
            result.tag = event.userdata;
            result.shutdown = event.id == 1;
            if event.error < 0 {
                result
                    .events
                    .push(PlayerEvent::Error(MpvError::from_code(event.error)));
            }
            if event.id == 21 {
                result.events.push(PlayerEvent::PlaybackRestart);
            }
            if event.id == 24 {
                result.events.push(PlayerEvent::Error(MpvError::Runtime));
            }
            if event.id == 7
                && let Some(end) = event.data.cast::<EndFile>().as_ref()
            {
                result.events.push(PlayerEvent::EndFile {
                    reason: end_reason(end.reason, end.error),
                    playlist_entry_id: end.playlist_entry_id,
                });
            }
            if event.id == PROPERTY_CHANGE
                && let Some(property) = event.data.cast::<Property>().as_ref()
            {
                let Some(name) = nodes::string(property.name) else {
                    return result;
                };
                let value = if property.format == 6 {
                    property
                        .data
                        .cast::<nodes::RawNode>()
                        .as_ref()
                        .map(|n| nodes::copy(n, 0))
                        .unwrap_or(Node::None)
                } else {
                    Node::None
                };
                result.events.extend(properties.event(&name, value));
            }
        }
        result
    }
}

fn end_reason(reason: i32, error: i32) -> EndReason {
    match reason {
        0 => EndReason::Eof,
        2 => EndReason::Stop,
        3 => EndReason::Quit,
        4 => EndReason::Error(MpvError::from_code(error)),
        5 => EndReason::Redirect,
        _ => EndReason::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_explicit_null_sink_skips_device_monitoring() {
        let mut options = crate::PlayerOptions::default();
        let monitors = |options: &crate::PlayerOptions| {
            observed(options).any(|name| name == "audio-device-list")
        };
        assert!(monitors(&options));
        options.extra.push(("ao".into(), "null".into()));
        assert!(!monitors(&options));
        assert_eq!(observed(&options).count(), OBSERVED.len() - 1);
        options.extra.push(("ao".into(), "wasapi".into()));
        assert!(monitors(&options));
    }

    #[test]
    fn end_reasons_preserve_sanitized_kinds() {
        assert_eq!(end_reason(4, -13), EndReason::Error(MpvError::Loading));
        assert_eq!(end_reason(0, 0), EndReason::Eof);
        assert_eq!(end_reason(2, 0), EndReason::Stop);
        assert_eq!(end_reason(1234, -1000), EndReason::Other);
    }
}
