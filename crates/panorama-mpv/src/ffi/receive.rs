use super::{Client, Handle, nodes};
use crate::{
    EndReason, MpvError, PlayerEvent,
    events::{Node, Properties},
};
use std::ffi::{c_char, c_int, c_void};

pub(crate) const OBSERVED: &[&str] = &[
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
    "sub-text",
    "sub-start/full",
    "sub-end/full",
];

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
    pub file_loaded: bool,
    pub started_entry: Option<i64>,
    pub command_entry: Option<i64>,
}

impl Client {
    pub(crate) fn receive(&self, properties: &mut Properties) -> Received {
        let mut result = Received {
            events: Vec::new(),
            reply: false,
            tag: 0,
            shutdown: false,
            file_loaded: false,
            started_entry: None,
            command_entry: None,
        };
        // SAFETY: Only the dedicated event thread waits on this live handle. Event
        // and nested payloads remain valid until its next wait and are copied here.
        unsafe {
            let Some(event) = (self.api.wait)(self.handle as Handle, 0.05).as_ref() else {
                return result;
            };
            result.reply = matches!(event.id, 4 | 5);
            result.tag = event.userdata;
            result.shutdown = event.id == 1;
            result.file_loaded = event.id == 8; // MPV_EVENT_FILE_LOADED
            // mpv_event_start_file contains the playlist ID. FILE_LOADED itself
            // carries no data and belongs to the last START_FILE.
            if event.id == 6 {
                result.started_entry = event.data.cast::<i64>().as_ref().copied();
            }
            // mpv_event_command contains a single mpv_node. loadfile returns
            // the newly assigned playlist ID before starting the new entry.
            if event.id == 5
                && event.error >= 0
                && let Some(node) = event.data.cast::<nodes::RawNode>().as_ref()
            {
                result.command_entry = nodes::copy(node, 0).get("playlist_entry_id").integer();
            }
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
            if event.id == 22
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
    fn end_reasons_preserve_sanitized_kinds() {
        assert_eq!(end_reason(4, -13), EndReason::Error(MpvError::Loading));
        assert_eq!(end_reason(0, 0), EndReason::Eof);
        assert_eq!(end_reason(2, 0), EndReason::Stop);
        assert_eq!(end_reason(1234, -1000), EndReason::Other);
    }
}
