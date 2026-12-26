//! Makes `panorama://` links open this executable on Windows, so a zip install joins a party from
//! a clicked invite with no installer run.
use std::path::Path;

#[cfg(target_os = "windows")]
const SCHEME_KEY: &str = r"Software\Classes\panorama";

/// The shell command that opens `exe` with the clicked link as its only argument, behind a marker
/// so a crafted link is never read as a flag.
pub fn command_for(exe: &Path) -> String {
    format!("\"{}\" --open-url \"%1\"", exe.display())
}

/// Registers the running executable for `panorama://` links when the keys are missing or point
/// elsewhere. A failure is logged and never stops startup.
pub fn register() {
    #[cfg(target_os = "windows")]
    {
        let result = std::env::current_exe()
            .map_err(|error| error.to_string())
            .and_then(|exe| {
                registry::ensure(SCHEME_KEY, &command_for(&exe)).map_err(|error| error.to_string())
            });
        match result {
            Ok(true) => crate::debug::log("panorama:// links registered".into()),
            Ok(false) => {}
            Err(error) => crate::debug::log(format!("panorama:// links not registered: {error}")),
        }
    }
}

/// Whether `command`, a scheme's registered shell command, opens this installation. `exe` is the
/// running executable; one that ran from another folder registered its own.
#[cfg(any(target_os = "windows", test))]
fn owned(command: &str, exe: &str) -> bool {
    let command = command.trim_start();
    let target = match command.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        // An unquoted path may hold spaces, so it ends where the program's name does.
        None => match command.to_ascii_lowercase().find(".exe") {
            Some(at) => &command[..at + 4],
            None => command,
        },
    };
    let plain = |path: &str| {
        path.replace('/', "\\")
            .trim_start_matches(r"\\?\")
            .to_lowercase()
    };
    let target = plain(target);
    !target.is_empty() && target == plain(exe)
}

/// Removes the `panorama://`, `stremio://` and `magnet:` registrations that still point here, for
/// the uninstaller, giving the last two back to the app that had them. Another copy of Panorama,
/// or another app, keeps its own.
pub fn unregister() {
    #[cfg(target_os = "windows")]
    {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let exe = exe.to_string_lossy();
        let here = |command: Option<String>| command.is_some_and(|command| owned(&command, &exe));
        if here(registry::command(SCHEME_KEY)) {
            registry::remove(SCHEME_KEY);
        }
        let mut backup = panorama_core::store::default_path()
            .and_then(|path| Some(read_backup(&path.parent()?.join(BACKUP))))
            .unwrap_or_default();
        // An older version's command, saved as what came before, goes with this executable.
        backup.retain(|_, previous| !owned(previous, &exe));
        let _ = give_back_all(
            &mut backup,
            |scheme| here(platform::current(scheme)),
            platform::give_back,
        );
    }
}

/// The links Panorama can open besides its own: addons and torrents.
pub const SCHEMES: [&str; 2] = ["stremio", "magnet"];
/// Where the handlers these links had before Panorama took them are kept, to give them back.
const BACKUP: &str = "link-handlers.json";

/// What opened each scheme before Panorama did.
type Backup = std::collections::BTreeMap<String, String>;

fn read_backup(path: &Path) -> Backup {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Gives every scheme that is `ours` back to what `backup` says it had. One that can't be given
/// back stays in the backup and doesn't hold up the others; its error is returned.
fn give_back_all(
    backup: &mut Backup,
    ours: impl Fn(&str) -> bool,
    give_back: impl Fn(&str, Option<&str>) -> Result<(), String>,
) -> Result<(), String> {
    let mut result = Ok(());
    for scheme in SCHEMES.into_iter().filter(|scheme| ours(scheme)) {
        match give_back(scheme, backup.get(scheme).map(String::as_str)) {
            Ok(()) => {
                backup.remove(scheme);
            }
            Err(error) => result = result.and(Err(error)),
        }
    }
    result
}

/// Points every scheme that isn't `ours` yet here, adding what had it to `backup`.
fn take_all(backup: &mut Backup) -> Result<(), String> {
    for scheme in SCHEMES {
        if platform::ours(scheme) {
            continue;
        }
        if let Some(previous) = platform::current(scheme) {
            backup.insert(scheme.to_owned(), previous);
        }
        platform::take(scheme)?;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn scheme_key(scheme: &str) -> String {
    format!(r"Software\Classes\{scheme}")
}

/// Whether `stremio://` and `magnet:` links open in Panorama.
pub fn opens_links() -> bool {
    SCHEMES.iter().all(|scheme| platform::ours(scheme))
}

/// Makes `stremio://` and `magnet:` links open in Panorama, keeping in `data_dir` what opened
/// them before; or gives them back to it. The user asks for this in Settings: an installed
/// Stremio or torrent client is never replaced unasked.
pub fn set_opens_links(on: bool, data_dir: &Path) -> Result<(), String> {
    let path = data_dir.join(BACKUP);
    let mut backup = read_backup(&path);
    let changed = if on {
        take_all(&mut backup)
    } else {
        give_back_all(&mut backup, platform::ours, platform::give_back)
    };
    // Kept even after a failure: a scheme may have changed hands before it.
    let bytes = serde_json::to_vec(&backup).map_err(|error| error.to_string())?;
    let saved = crate::party::handoff::write_private(&path, &String::from_utf8_lossy(&bytes))
        .map_err(|error| error.to_string());
    changed.and(saved)
}

#[cfg(target_os = "windows")]
mod platform {
    use super::{command_for, registry, scheme_key};

    fn ours_command() -> Option<String> {
        std::env::current_exe().ok().map(|exe| command_for(&exe))
    }

    pub fn current(scheme: &str) -> Option<String> {
        registry::command(&scheme_key(scheme))
    }

    pub fn ours(scheme: &str) -> bool {
        ours_command()
            .zip(current(scheme))
            .is_some_and(|(ours, set)| set.eq_ignore_ascii_case(&ours))
    }

    pub fn take(scheme: &str) -> Result<(), String> {
        let command = ours_command().ok_or("Panorama's location is unknown")?;
        let label = match scheme {
            "magnet" => "URL:Magnet link",
            _ => "URL:Stremio addon",
        };
        registry::ensure_labelled(&scheme_key(scheme), label, &command)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Puts back the command the scheme had in this user's settings, or removes Panorama's,
    /// which lets one set for the whole computer apply again.
    pub fn give_back(scheme: &str, previous: Option<&str>) -> Result<(), String> {
        let key = scheme_key(scheme);
        match previous {
            Some(previous) => registry::ensure_labelled(&key, "", previous)
                .map(|_| ())
                .map_err(|error| error.to_string()),
            None => {
                registry::remove(&key);
                Ok(())
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod platform {
    use objc2_foundation::NSString;
    use std::ffi::c_void;

    /// The bundle identifier `scripts/package-macos.sh` gives the app.
    pub(super) const BUNDLE_ID: &str = "dev.pbilly.panorama.native";

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn LSCopyDefaultHandlerForURLScheme(scheme: *const c_void) -> *const c_void;
        fn LSSetDefaultHandlerForURLScheme(scheme: *const c_void, handler: *const c_void) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: *const c_void);
    }

    pub fn current(scheme: &str) -> Option<String> {
        let scheme = NSString::from_str(scheme);
        // SAFETY: an NSString is a CFString (toll-free bridged) and outlives the call; the
        // returned string is owned (Copy rule), read, then released.
        unsafe {
            let handler = LSCopyDefaultHandlerForURLScheme((&*scheme as *const NSString).cast());
            if handler.is_null() {
                return None;
            }
            let text = (*handler.cast::<NSString>()).to_string();
            CFRelease(handler);
            Some(text)
        }
    }

    pub fn ours(scheme: &str) -> bool {
        current(scheme).is_some_and(|handler| handler.eq_ignore_ascii_case(BUNDLE_ID))
    }

    fn set(scheme: &str, handler: &str) -> Result<(), String> {
        let scheme = NSString::from_str(scheme);
        let handler = NSString::from_str(handler);
        // SAFETY: both NSStrings are CFStrings that outlive the call.
        let status = unsafe {
            LSSetDefaultHandlerForURLScheme(
                (&*scheme as *const NSString).cast(),
                (&*handler as *const NSString).cast(),
            )
        };
        (status == 0)
            .then_some(())
            .ok_or_else(|| format!("macOS refused the change ({status})"))
    }

    pub fn take(scheme: &str) -> Result<(), String> {
        set(scheme, BUNDLE_ID)
    }

    /// macOS can't leave a scheme without a handler: with nothing to give it back to, Panorama
    /// stays its handler.
    pub fn give_back(scheme: &str, previous: Option<&str>) -> Result<(), String> {
        match previous {
            Some(previous) => set(scheme, previous),
            None => Err(format!("No other app opens {scheme} links")),
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod platform {
    pub fn current(_: &str) -> Option<String> {
        None
    }
    pub fn ours(_: &str) -> bool {
        false
    }
    pub fn take(_: &str) -> Result<(), String> {
        Err("Not supported here".into())
    }
    pub fn give_back(_: &str, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod registry {
    use std::iter::once;
    use windows::{
        Win32::{
            Foundation::ERROR_SUCCESS,
            System::Registry::{
                HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegGetValueW, RegSetKeyValueW,
            },
        },
        core::{HSTRING, PCWSTR},
    };

    fn read(subkey: &str, name: Option<&str>) -> Option<String> {
        let subkey = HSTRING::from(subkey);
        let name = name.map(HSTRING::from);
        let subkey = PCWSTR(subkey.as_ptr());
        let name = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
        let mut bytes = 0u32;
        // SAFETY: the key and value names outlive the call, and a null data pointer asks only for
        // the size.
        let sized = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                name,
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut bytes),
            )
        };
        if sized != ERROR_SUCCESS {
            return None;
        }
        let mut buffer = vec![0u16; bytes as usize / 2 + 1];
        let mut capacity = (buffer.len() * 2) as u32;
        // SAFETY: `buffer` holds `capacity` bytes and outlives the call.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                name,
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut capacity),
            )
        };
        if read != ERROR_SUCCESS {
            return None;
        }
        let len = (capacity as usize / 2).min(buffer.len());
        Some(
            String::from_utf16_lossy(&buffer[..len])
                .trim_end_matches('\0')
                .to_owned(),
        )
    }

    fn write(subkey: &str, name: Option<&str>, value: &str) -> windows::core::Result<()> {
        let subkey = HSTRING::from(subkey);
        let name = name.map(HSTRING::from);
        let name = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
        let data: Vec<u16> = value.encode_utf16().chain(once(0)).collect();
        // SAFETY: `data` holds `len * 2` bytes and outlives the call; the key is created if absent.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                name,
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                (data.len() * 2) as u32,
            )
            .ok()
        }
    }

    /// Points `key` at `command`. Returns whether anything was written. The command goes last, so
    /// a half-written scheme is repaired by the next launch.
    pub fn ensure(key: &str, command: &str) -> windows::core::Result<bool> {
        ensure_labelled(key, "URL:Panorama watch party", command)
    }

    /// [`ensure`] with the scheme's own label; an empty label leaves the one there.
    pub fn ensure_labelled(key: &str, label: &str, command: &str) -> windows::core::Result<bool> {
        let open = format!(r"{key}\shell\open\command");
        let current = read(&open, None).is_some_and(|set| set.eq_ignore_ascii_case(command));
        if current && read(key, Some("URL Protocol")).is_some() {
            return Ok(false);
        }
        if !label.is_empty() {
            write(key, None, label)?;
        }
        write(key, Some("URL Protocol"), "")?;
        write(&open, None, command)?;
        Ok(true)
    }

    pub fn remove(key: &str) {
        use windows::Win32::System::Registry::RegDeleteTreeW;
        let key = HSTRING::from(key);
        // SAFETY: the key name outlives the call.
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) };
    }

    pub fn command(key: &str) -> Option<String> {
        read(&format!(r"{key}\shell\open\command"), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_quotes_the_exe_and_passes_the_link() {
        let command = command_for(Path::new(r"C:\Program Files\Panorama\panorama.exe"));
        assert_eq!(
            command,
            r#""C:\Program Files\Panorama\panorama.exe" --open-url "%1""#
        );
    }

    #[test]
    fn only_links_that_open_this_installation_are_ours() {
        let exe = r"C:\Users\sam\AppData\Local\PanoramaApp\current\panorama.exe";
        assert!(owned(&command_for(Path::new(exe)), exe));
        for ours in [
            r#""c:\users\SAM\AppData\Local\PanoramaApp\current\Panorama.exe" "%1""#,
            r#""\\?\C:\Users\sam\AppData\Local\PanoramaApp\current\panorama.exe" --open-url "%1""#,
            r#"C:/Users/sam/AppData/Local/PanoramaApp/current/panorama.exe "%1""#,
        ] {
            assert!(owned(ours, exe), "{ours}");
        }
        for other in [
            r#""D:\Panorama\panorama.exe" --open-url "%1""#,
            r#""C:\Users\sam\AppData\Local\PanoramaApp\current\panorama.exe.bak" "%1""#,
            r#""C:\Other\app.exe" "C:\Users\sam\AppData\Local\PanoramaApp\current\panorama.exe""#,
            r#""""#,
            "",
        ] {
            assert!(!owned(other, exe), "{other}");
        }
    }

    #[test]
    fn a_scheme_with_nothing_to_go_back_to_does_not_keep_the_others() {
        let mut backup = Backup::from([("magnet".into(), "org.torrents".into())]);
        let given = std::cell::RefCell::new(vec![]);
        let give_back = |scheme: &str, previous: Option<&str>| {
            let previous = previous.ok_or_else(|| format!("nothing opens {scheme}"))?;
            given.borrow_mut().push(format!("{scheme} {previous}"));
            Ok(())
        };
        let result = give_back_all(&mut backup, |_| true, give_back);
        assert_eq!(result, Err("nothing opens stremio".into()));
        assert_eq!(*given.borrow(), ["magnet org.torrents"]);
        assert!(backup.is_empty());

        // What fails to go back is kept for the next try, and another app's scheme is left alone.
        let mut backup = Backup::from(SCHEMES.map(|scheme| (scheme.into(), "previous".into())));
        let refuse = |_: &str, _: Option<&str>| Err("refused".to_owned());
        assert!(give_back_all(&mut backup, |scheme| scheme == "magnet", refuse).is_err());
        assert_eq!(backup.len(), 2);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn registering_writes_once_and_repairs_a_moved_exe() {
        let key = format!(r"Software\Classes\panorama-test-{}", std::process::id());
        registry::remove(&key);
        let here = command_for(Path::new(r"C:\a\panorama.exe"));
        let moved = command_for(Path::new(r"C:\b\panorama.exe"));
        assert!(registry::ensure(&key, &here).unwrap());
        assert!(!registry::ensure(&key, &here).unwrap());
        assert_eq!(registry::command(&key).as_deref(), Some(here.as_str()));
        assert!(registry::ensure(&key, &moved).unwrap());
        assert_eq!(registry::command(&key).as_deref(), Some(moved.as_str()));
        let old = r#""C:\b\panorama.exe" "%1""#;
        assert!(registry::ensure(&key, old).unwrap());
        assert!(registry::ensure(&key, &moved).unwrap());
        assert_eq!(registry::command(&key).as_deref(), Some(moved.as_str()));
        registry::remove(&key);
        assert_eq!(registry::command(&key), None);
    }
}
