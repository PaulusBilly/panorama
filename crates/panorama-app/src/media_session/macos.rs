//! macOS' remote commands (the media keys, AirPods, Control Center) and Now Playing.
#![allow(unsafe_code)]
use super::{NowPlaying, Press};
use block2::RcBlock;
use futures::channel::mpsc::UnboundedSender;
use objc2::{
    class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use std::ptr::NonNull;

#[link(name = "MediaPlayer", kind = "framework")]
unsafe extern "C" {
    static MPMediaItemPropertyTitle: &'static NSString;
    static MPMediaItemPropertyArtist: &'static NSString;
    static MPMediaItemPropertyPlaybackDuration: &'static NSString;
    static MPNowPlayingInfoPropertyElapsedPlaybackTime: &'static NSString;
    static MPNowPlayingInfoPropertyPlaybackRate: &'static NSString;
    static MPNowPlayingInfoPropertyMediaType: &'static NSString;
}

/// `MPRemoteCommandHandlerStatusSuccess`.
const HANDLED: isize = 0;
/// `MPNowPlayingInfoMediaTypeVideo`.
const VIDEO: usize = 2;
/// `MPNowPlayingPlaybackState`: playing, paused, stopped.
const PLAYING: usize = 1;
const PAUSED: usize = 2;
const STOPPED: usize = 3;

pub struct Session {
    /// Each command with the target Panorama added to it, removed again on drop.
    targets: Vec<(Retained<AnyObject>, Retained<AnyObject>)>,
    next: Retained<AnyObject>,
}

fn command(name: &str) -> Option<Retained<AnyObject>> {
    // SAFETY: the shared command center lives for the process; each command getter returns
    // an object the center keeps.
    unsafe {
        let center: Option<Retained<AnyObject>> =
            msg_send![class!(MPRemoteCommandCenter), sharedCommandCenter];
        let center = center?;
        match name {
            "play" => msg_send![&center, playCommand],
            "pause" => msg_send![&center, pauseCommand],
            "toggle" => msg_send![&center, togglePlayPauseCommand],
            "next" => msg_send![&center, nextTrackCommand],
            _ => None,
        }
    }
}

fn info_center() -> Option<Retained<AnyObject>> {
    // SAFETY: the default center lives for the process.
    unsafe { msg_send![class!(MPNowPlayingInfoCenter), defaultCenter] }
}

impl Session {
    pub fn new(_: &gpui::Window, presses: UnboundedSender<Press>) -> Result<Self, String> {
        let mut targets = Vec::new();
        for (name, press) in [
            ("play", Press::Play),
            ("pause", Press::Pause),
            ("toggle", Press::Toggle),
            ("next", Press::Next),
        ] {
            let command = command(name).ok_or("MediaPlayer is unavailable")?;
            let presses = presses.clone();
            let handler = RcBlock::new(move |_event: NonNull<AnyObject>| -> isize {
                let _ = presses.unbounded_send(press);
                HANDLED
            });
            // SAFETY: the block matches `MPRemoteCommandHandlerStatus (^)(MPRemoteCommandEvent *)`
            // and is copied by the command; the returned target is kept to remove it.
            let target: Option<Retained<AnyObject>> =
                unsafe { msg_send![&command, addTargetWithHandler: &*handler] };
            let target = target.ok_or("MediaPlayer refused the handler")?;
            targets.push((command, target));
        }
        let next = command("next").ok_or("MediaPlayer is unavailable")?;
        // SAFETY: `enabled` is a BOOL property of MPRemoteCommand.
        unsafe {
            let _: () = msg_send![&next, setEnabled: Bool::NO];
        }
        Ok(Self { targets, next })
    }

    pub fn show(&mut self, now: &NowPlaying) -> Result<(), String> {
        let center = info_center().ok_or("MediaPlayer is unavailable")?;
        let title = NSString::from_str(&now.title);
        let artist = NSString::from_str(now.subtitle.as_deref().unwrap_or(""));
        let duration = NSNumber::new_f64(now.duration.unwrap_or(0.0));
        let elapsed = NSNumber::new_f64(now.position.max(0.0));
        let rate = NSNumber::new_f64(if now.playing { 1.0 } else { 0.0 });
        let kind = NSNumber::new_usize(VIDEO);
        // SAFETY: the keys are MediaPlayer's own string constants, which live for the process.
        let keys: [&NSString; 6] = unsafe {
            [
                MPMediaItemPropertyTitle,
                MPMediaItemPropertyArtist,
                MPMediaItemPropertyPlaybackDuration,
                MPNowPlayingInfoPropertyElapsedPlaybackTime,
                MPNowPlayingInfoPropertyPlaybackRate,
                MPNowPlayingInfoPropertyMediaType,
            ]
        };
        let values: [&AnyObject; 6] = [
            title.as_ref(),
            artist.as_ref(),
            duration.as_ref(),
            elapsed.as_ref(),
            rate.as_ref(),
            kind.as_ref(),
        ];
        let info = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &values);
        let state = if now.playing { PLAYING } else { PAUSED };
        // SAFETY: `nowPlayingInfo` takes an NSDictionary of these keys; `playbackState` is
        // an NSUInteger enum property on macOS; `enabled` is a BOOL.
        unsafe {
            let _: () = msg_send![&center, setNowPlayingInfo: &*info];
            let _: () = msg_send![&center, setPlaybackState: state];
            let _: () = msg_send![&self.next, setEnabled: Bool::new(now.can_next)];
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for (command, target) in &self.targets {
            // SAFETY: `target` was returned by `addTargetWithHandler:` on this command.
            unsafe {
                let _: () = msg_send![command, removeTarget: &**target];
            }
        }
        if let Some(center) = info_center() {
            // SAFETY: a nil dictionary clears Now Playing.
            unsafe {
                let _: () = msg_send![&center, setNowPlayingInfo: std::ptr::null::<AnyObject>()];
                let _: () = msg_send![&center, setPlaybackState: STOPPED];
            }
        }
    }
}
