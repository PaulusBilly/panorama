//! The Mac menu bar's Panorama menu. Windows has no menu bar; Settings has the same check.
use crate::app::AppShell;
use gpui::{App, Context, Window};

gpui::actions!(panorama_app, [CheckForUpdates, HidePanorama, QuitPanorama]);

/// Puts the Panorama menu in the menu bar on a Mac.
pub fn install(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        use gpui::{KeyBinding, Menu, MenuItem};
        cx.on_action(|_: &CheckForUpdates, cx| {
            with_shell(cx, |shell, window, cx| shell.open_update(true, window, cx));
        });
        cx.on_action(|_: &QuitPanorama, cx| {
            with_shell(cx, |shell, window, cx| {
                shell.request_quit(false, window, cx)
            });
        });
        cx.on_action(|_: &HidePanorama, cx| cx.hide());
        cx.bind_keys([
            KeyBinding::new("cmd-q", QuitPanorama, None),
            KeyBinding::new("cmd-h", HidePanorama, None),
        ]);
        cx.set_menus(vec![Menu {
            name: "Panorama".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Check for Updates…", CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Hide Panorama", HidePanorama),
                MenuItem::separator(),
                MenuItem::action("Quit Panorama", QuitPanorama),
            ],
        }]);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = cx;
}

/// Runs `f` on the open window's shell, if there is one.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn with_shell(cx: &mut App, f: impl FnOnce(&mut AppShell, &mut Window, &mut Context<AppShell>)) {
    let Some(handle) = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<gpui_component::Root>())
    else {
        return;
    };
    let _ = handle.update(cx, |root, window, cx| {
        if let Ok(shell) = root.view().clone().downcast::<AppShell>() {
            shell.update(cx, |shell, cx| f(shell, window, cx));
        }
    });
}
