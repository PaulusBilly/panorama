//! Says why Panorama can't open on Windows, where a release build has no console to print to: a
//! message box, and a log beside the app's data that names no links, keys or user folder. Every
//! function here does nothing on other systems.
use std::path::PathBuf;
#[cfg(any(windows, test))]
use std::{io::Write, path::Path};

/// Windows 10 version 1803, the first with everything GPUI and libmpv call.
#[cfg(any(windows, test))]
const MIN_BUILD: u32 = 17134;
#[cfg(any(windows, test))]
const LOG: &str = "startup-error.log";
/// The log starts over past this size.
#[cfg(any(windows, test))]
const MAX_LOG: u64 = 64 * 1024;
#[cfg(any(windows, test))]
const MAX_MESSAGE: usize = 600;

/// Writes every later panic to the log and shows one that ends Panorama. `quiet` shows nothing,
/// for captures and CI, where nobody could close the box. Call from the main thread, after any
/// other panic hook is in place.
pub fn install(quiet: bool, data_dir: Option<PathBuf>) {
    #[cfg(windows)]
    windows_impl::install(quiet, data_dir);
    #[cfg(not(windows))]
    let _ = (quiet, data_dir);
}

/// Shows and logs an error that kept the window from opening.
pub fn failed(error: &str) {
    #[cfg(windows)]
    windows_impl::failed(error);
    #[cfg(not(windows))]
    let _ = error;
}

/// Whether this Windows is too old, after saying so.
pub fn unsupported() -> bool {
    #[cfg(windows)]
    return windows_impl::unsupported();
    #[cfg(not(windows))]
    false
}

/// A build that couldn't be read is let through: refusing to open would be the worse mistake.
#[cfg(any(windows, test))]
fn supported(build: Option<u32>) -> bool {
    build.is_none_or(|build| build >= MIN_BUILD)
}

/// `text` without links, long tokens or the user's folder, and cut short. Errors can quote a
/// stream's address, which may carry a key.
#[cfg(any(windows, test))]
fn sanitized(text: &str, home: Option<&Path>) -> String {
    let mut text = text.to_owned();
    if let Some(home) = home
        .map(Path::to_string_lossy)
        .filter(|home| home.len() > 3)
    {
        text = text.replace(&*home, "~");
    }
    let secret = |word: &str| {
        let lower = word.to_ascii_lowercase();
        ["://", "magnet:", "token=", "key=", "bearer"]
            .iter()
            .any(|mark| lower.contains(mark))
            || word
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|part| part.len() >= 24 && part.bytes().any(|b| b.is_ascii_digit()))
    };
    let lines = text.lines().map(|line| {
        let words = line
            .split_whitespace()
            .map(|word| if secret(word) { "[removed]" } else { word });
        words.collect::<Vec<_>>().join(" ")
    });
    let text = lines.collect::<Vec<_>>().join("\n");
    match text.char_indices().nth(MAX_MESSAGE) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

/// Adds `entry` to the log in the first of `dirs` that takes it, and returns where that was.
#[cfg(any(windows, test))]
fn write_log(dirs: &[PathBuf], entry: &str) -> Option<PathBuf> {
    dirs.iter().find_map(|dir| {
        std::fs::create_dir_all(dir).ok()?;
        let path = dir.join(LOG);
        let over = std::fs::metadata(&path).is_ok_and(|file| file.len() > MAX_LOG);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(over)
            .append(!over)
            .open(&path)
            .ok()?;
        writeln!(file, "{entry}").ok()?;
        Some(path)
    })
}

#[cfg(any(windows, test))]
fn message(lead: &str, detail: &str, log: Option<&Path>) -> String {
    let mut text = format!("{lead}\n\n{detail}");
    if let Some(log) = log {
        text.push_str(&format!("\n\nDetails were saved to:\n{}", log.display()));
    }
    text
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    };
    use windows::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::{
            System::SystemInformation::OSVERSIONINFOW,
            UI::WindowsAndMessaging::{
                MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TASKMODAL, MessageBoxW,
            },
        },
        core::HSTRING,
    };

    struct Setup {
        quiet: bool,
        dirs: Vec<PathBuf>,
    }
    static SETUP: OnceLock<Setup> = OnceLock::new();
    /// One box per run: a second failure while closing adds nothing.
    static SHOWN: AtomicBool = AtomicBool::new(false);

    pub fn install(quiet: bool, data_dir: Option<PathBuf>) {
        let data_dir = data_dir.or_else(|| {
            panorama_core::store::default_path().and_then(|path| path.parent().map(Into::into))
        });
        let setup = Setup {
            quiet,
            dirs: data_dir.into_iter().chain([std::env::temp_dir()]).collect(),
        };
        if SETUP.set(setup).is_err() {
            return;
        }
        let main = std::thread::current().id();
        let next = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            next(info);
            let text = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unknown error");
            let place = info
                .location()
                .map(|at| format!(" ({}:{})", at.file(), at.line()))
                .unwrap_or_default();
            let detail = clean(&format!("{text}{place}"));
            let log = record(&detail);
            // A panic elsewhere fails one job and Panorama stays open.
            if std::thread::current().id() == main {
                show(message(
                    "Panorama stopped because of an error. Open it again to continue.",
                    &detail,
                    log.as_deref(),
                ));
            }
        }));
    }

    pub fn failed(error: &str) {
        let detail = clean(error);
        let log = record(&detail);
        show(message(
            "Panorama couldn't open. Updating your graphics driver often fixes this.",
            &detail,
            log.as_deref(),
        ));
    }

    pub fn unsupported() -> bool {
        let build = build();
        if supported(build) {
            return false;
        }
        let detail = format!(
            "Panorama needs Windows 10 version 1803 (build {MIN_BUILD}) or newer. This computer \
             has build {}. Install the latest Windows updates, then open Panorama again.",
            build.unwrap_or_default()
        );
        record(&detail);
        show(detail);
        true
    }

    /// The real build number: `GetVersionExW` answers with whatever the manifest claims.
    fn build() -> Option<u32> {
        let mut version = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: `version` is a live, writable structure that states its own size.
        unsafe { RtlGetVersion(&mut version) }
            .is_ok()
            .then_some(version.dwBuildNumber)
    }

    fn clean(text: &str) -> String {
        sanitized(
            text,
            std::env::var_os("USERPROFILE").as_deref().map(Path::new),
        )
    }

    fn record(detail: &str) -> Option<PathBuf> {
        let entry = format!(
            "{} Panorama {}, Windows build {}\n{detail}\n",
            chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ"),
            env!("CARGO_PKG_VERSION"),
            build().map_or("unknown".into(), |build| build.to_string()),
        );
        write_log(&SETUP.get()?.dirs, &entry)
    }

    /// Waits until the box is closed. It runs on a thread of its own: on the main one it would
    /// pump the messages of a window whose state a panic left half changed.
    fn show(text: String) {
        if SETUP.get().is_none_or(|setup| setup.quiet) || SHOWN.swap(true, Ordering::SeqCst) {
            return;
        }
        let shown = std::thread::Builder::new().spawn(move || {
            let (text, title) = (HSTRING::from(text), HSTRING::from("Panorama"));
            // SAFETY: both strings outlive the call, and the box has no owner window.
            unsafe {
                MessageBoxW(
                    None,
                    &text,
                    &title,
                    MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TASKMODAL,
                )
            };
        });
        if let Ok(shown) = shown {
            let _ = shown.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_before_1803_is_refused_and_an_unknown_one_is_not() {
        assert!(!supported(Some(9600)));
        assert!(!supported(Some(16299)));
        assert!(supported(Some(17134)));
        assert!(supported(Some(26100)));
        assert!(supported(None));
    }

    #[test]
    fn the_message_keeps_the_reason_and_drops_what_identifies_someone() {
        let text = sanitized(
            "Cannot open C:\\Users\\sam\\AppData\\x.db at https://host.test/a?token=abc\n\
             magnet:?xt=urn 0123456789abcdef0123456789abcdef01234567 0x80070005",
            Some(Path::new("C:\\Users\\sam")),
        );
        assert_eq!(
            text,
            "Cannot open ~\\AppData\\x.db at [removed]\n[removed] [removed] 0x80070005"
        );
        let long = sanitized(&"é ".repeat(2000), None);
        assert_eq!(long.chars().count(), MAX_MESSAGE + 1);
    }

    #[test]
    fn the_log_falls_back_to_the_next_folder_and_starts_over_when_large() {
        let dir = std::env::temp_dir().join(format!("panorama-alert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A file where the first folder should be.
        let blocked = dir.join("blocked");
        std::fs::write(&blocked, "").unwrap();
        let dirs = [blocked, dir.join("ok")];
        let path = write_log(&dirs, "first").unwrap();
        assert_eq!(path, dir.join("ok").join(LOG));
        write_log(&dirs, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\nsecond\n");
        std::fs::write(&path, vec![b'x'; MAX_LOG as usize + 1]).unwrap();
        write_log(&dirs, "third").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "third\n");
        assert!(message("Lead", "Why", Some(&path)).ends_with(&path.display().to_string()));
        assert_eq!(message("Lead", "Why", None), "Lead\n\nWhy");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
