//! The macOS traffic lights, faded with the player's chrome.
use gpui::Window;

/// Sets the close, minimise and zoom buttons' opacity; at 0 they also stop taking clicks.
#[cfg(target_os = "macos")]
pub fn set_opacity(window: &Window, opacity: f32) {
    use objc2_app_kit::{NSView, NSWindowButton};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: AppKit handles carry GPUI's live NSView; GPUI renders on the main thread.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(window) = view.window() else {
        return;
    };
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(button) = window.standardWindowButton(kind) {
            button.setAlphaValue(f64::from(opacity.clamp(0.0, 1.0)));
            button.setHidden(opacity <= 0.0);
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_opacity(_: &Window, _: f32) {}

/// Distinguish minimizing from ordinary occlusion or switching workspaces.
#[cfg(any(target_os = "macos", windows))]
pub fn minimized(window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    match handle.as_raw() {
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(handle) => {
            // SAFETY: GPUI's live NSView is borrowed on the main thread.
            let view = unsafe { handle.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
            view.window().is_some_and(|window| window.isMiniaturized())
        }
        #[cfg(windows)]
        RawWindowHandle::Win32(handle) => {
            use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::IsIconic};
            // SAFETY: The GPUI window is borrowed for the duration of this query.
            unsafe { IsIconic(HWND(handle.hwnd.get() as *mut _)).as_bool() }
        }
        _ => false,
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn minimized(_: &Window) -> bool {
    false
}

/// Keeps a fullscreen window over its whole monitor. GPUI gives it the size Windows suggests when
/// the display scale changes, and leaves it alone when the resolution does.
#[cfg(windows)]
pub(crate) mod fullscreen {
    use crate::{
        app::AppShell,
        playback::surface::{SurfaceRect, fullscreen_refit},
    };
    use gpui::{Context, Subscription, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::{HWND, RECT},
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        UI::WindowsAndMessaging::{GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos},
    };

    pub fn keep_fitted(window: &mut Window, cx: &mut Context<AppShell>) -> [Subscription; 2] {
        [
            cx.observe_window_bounds(window, |_, window, cx| refit(window, cx)),
            cx.observe_window_display(window, |_, window, cx| refit(window, cx)),
        ]
    }

    fn refit(window: &mut Window, cx: &mut Context<AppShell>) {
        if !window.is_fullscreen() {
            return;
        }
        cx.spawn_in(window, async move |_, cx| {
            // Fullscreen may have ended since, and a minimized window is fitted once it is back.
            let hwnd = cx.update(|window, _| {
                (window.is_fullscreen() && !super::minimized(window))
                    .then(|| hwnd(window))
                    .flatten()
            });
            // Outside the update: Windows reports the new size before SetWindowPos returns, and
            // GPUI drops the report while the app is borrowed.
            if let Ok(Some(hwnd)) = hwnd {
                fit(hwnd);
            }
        })
        .detach();
    }

    fn hwnd(window: &Window) -> Option<HWND> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut _)),
            _ => None,
        }
    }

    fn fit(hwnd: HWND) {
        let mut window = RECT::default();
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: GPUI's window was open just before, on this thread; Windows rejects a stale
        // handle. Both structures outlive the calls that fill them.
        unsafe {
            if GetWindowRect(hwnd, &mut window).is_err()
                || !GetMonitorInfoW(
                    MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                    &mut monitor,
                )
                .as_bool()
            {
                return;
            }
            if let Some(to) = fullscreen_refit(rect(window), rect(monitor.rcMonitor)) {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    to.x,
                    to.y,
                    to.width,
                    to.height,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        }
    }

    fn rect(rect: RECT) -> SurfaceRect {
        SurfaceRect {
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        }
    }
}

/// Dock Quit bypasses both the window's close callback and the keyboard shortcut.
/// GPUI 0.3.0 exposes only the non-cancellable applicationWillTerminate notification.
#[cfg(target_os = "macos")]
pub(crate) mod native_quit {
    use crate::app::AppShell;
    use futures::{StreamExt, channel::mpsc};
    use gpui::{Context, Window};
    use objc2::{
        ffi,
        runtime::{AnyClass, AnyObject, Imp, Sel},
        sel,
    };
    use std::cell::RefCell;

    thread_local! {
        static REQUEST: RefCell<Option<mpsc::UnboundedSender<()>>> = const { RefCell::new(None) };
    }

    extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, _: &AnyObject) -> usize {
        let queued =
            REQUEST.with_borrow(|tx| tx.as_ref().is_some_and(|tx| tx.unbounded_send(()).is_ok()));
        if queued { 0 } else { 1 }
    }

    pub fn install(window: &Window, cx: &mut Context<AppShell>) {
        let Some(class) = AnyClass::get(c"GPUIApplicationDelegate") else {
            return;
        };
        let selector = sel!(applicationShouldTerminate:);
        if class.instance_method(selector).is_some() {
            return;
        }
        type Handler = extern "C-unwind" fn(&AnyObject, Sel, &AnyObject) -> usize;
        // SAFETY: AppKit calls the delegate on the main thread with self, _cmd and
        // NSApplication. NSApplicationTerminateReply is NSUInteger on 64-bit macOS.
        let installed = unsafe {
            ffi::class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                selector,
                std::mem::transmute::<Handler, Imp>(should_terminate),
                c"Q@:@".as_ptr(),
            )
        };
        if !installed.as_bool() {
            return;
        }
        let (tx, mut rx) = mpsc::unbounded();
        REQUEST.with_borrow_mut(|slot| *slot = Some(tx));
        cx.spawn_in(window, async move |shell, cx| {
            while rx.next().await.is_some() {
                if shell
                    .update_in(cx, |shell, window, cx| {
                        cx.activate(true);
                        window.activate_window();
                        shell.request_quit(false, window, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn allow() {
        REQUEST.with_borrow_mut(|slot| *slot = None);
    }
}
