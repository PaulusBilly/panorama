//! Windows and macOS window capture isolated from the UI thread.
use gpui::{Context, Window};
use std::{path::PathBuf, sync::mpsc::Sender};

/// Schedule capture after a settled frame, then close the window after background I/O.
pub fn schedule<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    path: PathBuf,
    outcome: Sender<Result<(), String>>,
    state: gpui::Entity<crate::app_state::AppState>,
) {
    let handle = window_handle(window);
    let executor = cx.background_executor().clone();
    window.on_next_frame(move |_, cx| {
        let task = executor.spawn(async move { handle.and_then(|handle| capture(handle, &path)) });
        cx.spawn(async move |cx| {
            let result = task.await;
            let done = cx.update(|cx| {
                state
                    .read(cx)
                    .playback
                    .host
                    .as_ref()
                    .map(|host| host.shutdown())
            });
            if let Some(done) = done {
                crate::playback::window::wait_for_shutdown(done, |duration| {
                    cx.background_executor().timer(duration)
                })
                .await;
            }
            let test =
                cx.update(|cx| state.update(cx, |state, _| state.diagnostics.test_host.take()));
            if let Some(test) = test {
                test.close().await;
            }
            let _ = outcome.send(result);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

#[cfg(target_os = "windows")]
fn window_handle(window: &Window) -> Result<usize, String> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).map_err(|error| error.to_string())?;
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => Ok(handle.hwnd.get() as usize),
        _ => Err("Window capture requires a Windows HWND".into()),
    }
}

/// The `NSWindow` number, which `screencapture -l` accepts as a window ID.
#[cfg(target_os = "macos")]
fn window_handle(window: &Window) -> Result<usize, String> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).map_err(|error| error.to_string())?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err("Window capture requires an AppKit view".into());
    };
    // SAFETY: AppKit handles carry GPUI's live NSView; this runs on the main thread.
    let view = unsafe { handle.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
    let window = view.window().ok_or("The view has no window")?;
    usize::try_from(window.windowNumber()).map_err(|error| error.to_string())
}

/// Captures the window's content including the mpv layer composited beneath GPUI.
#[cfg(target_os = "macos")]
fn capture(handle: usize, path: &std::path::Path) -> Result<(), String> {
    let status = std::process::Command::new("screencapture")
        .args(["-x", "-o", "-l", &handle.to_string()])
        .arg(path)
        .status()
        .map_err(|error| error.to_string())?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("screencapture failed: {status}"))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn window_handle(_: &Window) -> Result<usize, String> {
    Err("--screenshot window capture is implemented only on Windows and macOS".into())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn capture(_: usize, _: &std::path::Path) -> Result<(), String> {
    Err("--screenshot window capture is implemented only on Windows and macOS".into())
}

#[cfg(target_os = "windows")]
fn capture(handle: usize, path: &std::path::Path) -> Result<(), String> {
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    use std::{
        fs::File,
        io::{BufWriter, Write},
    };
    use windows::Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::Gdi::*,
        Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
        UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, IsIconic},
    };
    const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
    unsafe {
        let hwnd = HWND(handle as *mut _);
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client).map_err(|error| error.to_string())?;
        let (width, height) = (client.right - client.left, client.bottom - client.top);
        if width <= 0 || height <= 0 || IsIconic(hwnd).as_bool() {
            return Err("Cannot capture a minimized or empty window".into());
        }
        let mut outer = RECT::default();
        GetWindowRect(hwnd, &mut outer).map_err(|error| error.to_string())?;
        let mut origin = POINT { x: 0, y: 0 };
        if !ClientToScreen(hwnd, &mut origin).as_bool() {
            return Err("ClientToScreen failed".into());
        }
        let (left, top) = (origin.x - outer.left, origin.y - outer.top);
        let (full_width, full_height) = (outer.right - outer.left, outer.bottom - outer.top);
        if left < 0 || top < 0 || left + width > full_width || top + height > full_height {
            return Err("The client area lies outside the window rectangle".into());
        }
        let desktop = GetDC(None);
        if desktop.is_invalid() {
            return Err("GetDC(desktop) failed; an interactive desktop is required".into());
        }
        let memory = CreateCompatibleDC(Some(desktop));
        if memory.is_invalid() {
            ReleaseDC(None, desktop);
            return Err("CreateCompatibleDC failed".into());
        }
        let bitmap = CreateCompatibleBitmap(desktop, full_width, full_height);
        if bitmap.is_invalid() {
            let _ = DeleteDC(memory);
            ReleaseDC(None, desktop);
            return Err("CreateCompatibleBitmap failed".into());
        }
        let old = SelectObject(memory, bitmap.into());
        if old.is_invalid() {
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(memory);
            ReleaseDC(None, desktop);
            return Err("SelectObject failed".into());
        }
        let result = (|| {
            if !PrintWindow(hwnd, memory, PW_RENDERFULLCONTENT).as_bool() {
                return Err("PrintWindow failed".to_string());
            }
            SelectObject(memory, old);
            let length = (full_width as usize)
                .checked_mul(full_height as usize)
                .and_then(|size| size.checked_mul(4))
                .ok_or("Capture dimensions overflow")?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(length)
                .map_err(|error| error.to_string())?;
            bytes.resize(length, 0u8);
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: full_width,
                    biHeight: -full_height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            if GetDIBits(
                memory,
                bitmap,
                0,
                full_height as u32,
                Some(bytes.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            ) != full_height
            {
                return Err("GetDIBits failed".into());
            }
            let stride = full_width as usize * 4;
            let row = width as usize * 4;
            let mut cropped = Vec::with_capacity(row * height as usize);
            for y in 0..height as usize {
                let start = (top as usize + y) * stride + left as usize * 4;
                cropped.extend_from_slice(&bytes[start..start + row]);
            }
            for pixel in cropped.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            let file =
                File::create(path).map_err(|error| format!("{}: {error}", path.display()))?;
            let mut writer = BufWriter::new(file);
            PngEncoder::new(&mut writer)
                .write_image(
                    &cropped,
                    width as u32,
                    height as u32,
                    ExtendedColorType::Rgba8,
                )
                .map_err(|error| error.to_string())?;
            writer.flush().map_err(|error| error.to_string())?;
            Ok(())
        })();
        SelectObject(memory, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, desktop);
        result
    }
}
