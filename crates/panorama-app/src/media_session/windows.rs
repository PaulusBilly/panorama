//! Windows' System Media Transport Controls, taken for Panorama's own window.
use super::{NowPlaying, Press};
use futures::channel::mpsc::UnboundedSender;
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
        SystemMediaTransportControlsTimelineProperties,
    },
    Win32::{Foundation::HWND, System::WinRT::ISystemMediaTransportControlsInterop},
    core::{HSTRING, Ref, factory},
};

pub struct Session {
    controls: SystemMediaTransportControls,
    token: i64,
}

impl Session {
    pub fn new(window: &gpui::Window, presses: UnboundedSender<Press>) -> Result<Self, String> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let handle = HasWindowHandle::window_handle(window).map_err(|error| error.to_string())?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return Err("not a Win32 window".into());
        };
        let hwnd = HWND(handle.hwnd.get() as *mut _);
        Self::for_window(hwnd, presses).map_err(|error| error.to_string())
    }

    #[allow(unsafe_code)]
    fn for_window(hwnd: HWND, presses: UnboundedSender<Press>) -> windows::core::Result<Self> {
        let interop =
            factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        // SAFETY: `hwnd` is GPUI's live window, borrowed on the thread that owns it.
        let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd) }?;
        controls.SetIsEnabled(true)?;
        controls.SetIsPlayEnabled(true)?;
        controls.SetIsPauseEnabled(true)?;
        controls.SetIsNextEnabled(false)?;
        let token = controls.ButtonPressed(&TypedEventHandler::new(
            move |_: Ref<SystemMediaTransportControls>,
                  args: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
                let press = match args.ok()?.Button()? {
                    SystemMediaTransportControlsButton::Play => Press::Play,
                    SystemMediaTransportControlsButton::Pause => Press::Pause,
                    SystemMediaTransportControlsButton::Next => Press::Next,
                    _ => return Ok(()),
                };
                let _ = presses.unbounded_send(press);
                Ok(())
            },
        ))?;
        Ok(Self { controls, token })
    }

    pub fn show(&mut self, now: &NowPlaying) -> windows::core::Result<()> {
        let controls = &self.controls;
        controls.SetPlaybackStatus(if now.playing {
            MediaPlaybackStatus::Playing
        } else {
            MediaPlaybackStatus::Paused
        })?;
        controls.SetIsNextEnabled(now.can_next)?;
        let display = controls.DisplayUpdater()?;
        display.SetType(MediaPlaybackType::Video)?;
        let video = display.VideoProperties()?;
        video.SetTitle(&HSTRING::from(now.title.as_str()))?;
        video.SetSubtitle(&HSTRING::from(now.subtitle.as_deref().unwrap_or("")))?;
        display.Update()?;
        let timeline = SystemMediaTransportControlsTimelineProperties::new()?;
        let ticks = |seconds: f64| TimeSpan {
            Duration: (seconds.max(0.0) * 10_000_000.0) as i64,
        };
        let end = now.duration.unwrap_or(now.position);
        timeline.SetStartTime(ticks(0.0))?;
        timeline.SetMinSeekTime(ticks(0.0))?;
        timeline.SetEndTime(ticks(end))?;
        timeline.SetMaxSeekTime(ticks(end))?;
        timeline.SetPosition(ticks(now.position.min(end)))?;
        controls.UpdateTimelineProperties(&timeline)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.controls.RemoveButtonPressed(self.token);
        if let Ok(display) = self.controls.DisplayUpdater() {
            let _ = display.ClearAll();
            let _ = display.Update();
        }
        let _ = self.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        let _ = self.controls.SetIsEnabled(false);
    }
}
