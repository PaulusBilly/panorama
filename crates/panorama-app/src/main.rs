#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui::{Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};
use panorama_app::{
    app::AppShell,
    app_state::AppState,
    args::Args,
    assets::{self, Assets},
    debug, party,
    services::{self, ServicesHost, StartupError},
    startup_alert,
    theme::Theme,
};
use std::{process::ExitCode, sync::mpsc, time::Duration};

fn main() -> ExitCode {
    panorama_app::updater::startup();
    let args = match Args::parse(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            debug::report(&error);
            return ExitCode::FAILURE;
        }
    };
    let _logger = debug::logger();
    if args.synthetic_panic {
        panorama_app::error_reporting::mark_synthetic();
    }
    panorama_app::error_reporting::watch_panics();
    let quiet = args.screenshot.is_some() || std::env::var_os("CI").is_some();
    startup_alert::install(quiet, args.data_dir.clone());
    if startup_alert::unsupported() {
        return ExitCode::FAILURE;
    }
    let runtime = match services::runtime() {
        Ok(runtime) => runtime,
        Err(StartupError::Failed(message)) => {
            return panorama_app::startup_error::show(message);
        }
        Err(StartupError::Locked) => return ExitCode::FAILURE,
    };
    let host = ServicesHost::new(
        runtime.handle().clone(),
        args.fixtures,
        args.data_dir.clone(),
    );
    let initial = runtime.block_on(host.start());
    let locked = matches!(initial, Err(StartupError::Locked));
    let opened = args
        .party_join
        .clone()
        .or_else(|| args.opened.as_ref().map(|opened| opened.link().to_owned()));
    if locked
        && let Some(link) = &opened
        && host
            .data_dir()
            .is_some_and(|dir| party::handoff::deliver(&dir, link).is_ok())
    {
        return ExitCode::SUCCESS;
    }
    if !locked && args.screenshot.is_none() {
        panorama_app::link_handler::register();
    }
    let screenshot = args.screenshot.clone();
    let capture_requested = screenshot.is_some();
    let (outcome, results) = mpsc::channel();
    let startup_outcome = outcome.clone();
    let application = gpui_platform::application()
        .with_assets(Assets)
        .with_quit_mode(QuitMode::LastWindowClosed);
    #[cfg(target_os = "macos")]
    if let Some(dir) = host.data_dir() {
        application.on_open_urls(move |urls| party::handoff::deliver_first_valid(&dir, &urls));
    }
    application.run(move |cx| {
        gpui_component::init(cx);
        cx.bind_keys([
            gpui::KeyBinding::new(
                "tab",
                panorama_app::film_grid::NextCard,
                Some("PanoramaCard"),
            ),
            gpui::KeyBinding::new(
                "shift-tab",
                panorama_app::film_grid::PreviousCard,
                Some("PanoramaCard"),
            ),
            gpui::KeyBinding::new("tab", panorama_app::login::NextField, Some("PanoramaLogin")),
            gpui::KeyBinding::new(
                "shift-tab",
                panorama_app::login::PreviousField,
                Some("PanoramaLogin"),
            ),
            gpui::KeyBinding::new(
                "escape",
                panorama_app::login::CloseDialog,
                Some("PanoramaLogin"),
            ),
            gpui::KeyBinding::new("enter", panorama_app::login::Submit, Some("PanoramaLogin")),
            gpui::KeyBinding::new(
                "tab",
                panorama_app::party_lobby::NextControl,
                Some("PanoramaLobby"),
            ),
            gpui::KeyBinding::new(
                "shift-tab",
                panorama_app::party_lobby::PreviousControl,
                Some("PanoramaLobby"),
            ),
            gpui::KeyBinding::new(
                "escape",
                panorama_app::party_lobby::CloseLobby,
                Some("PanoramaLobby"),
            ),
        ]);
        if let Err(error) = assets::register_fonts(cx) {
            startup_alert::failed(&error);
            let _ = startup_outcome.send(Err(error));
            cx.quit();
            return;
        }
        Theme::default().install(cx);
        if !capture_requested {
            panorama_app::app_menu::install(cx);
        }
        let (width, height) = args.size.unwrap_or((1280.0, 800.0));
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let result = cx.open_window(
            WindowOptions {
                // A window asked for at a size, as every screenshot is, gets it; a normal launch fills the screen without entering full screen.
                window_bounds: Some(if args.size.is_some() || args.screenshot.is_some() {
                    WindowBounds::Windowed(bounds)
                } else {
                    WindowBounds::Maximized(bounds)
                }),
                window_min_size: Some(if capture_requested {
                    size(px(320.0), px(320.0))
                } else {
                    size(px(960.0), px(600.0))
                }),
                // macOS drags come from the titlebar strip, so AppKit adds no double-click delay.
                app_owns_titlebar_drag: true,
                // A capture runs while someone works: it must not take their keystrokes or focus.
                focus: !capture_requested,
                titlebar: Some(TitlebarOptions {
                    title: Some("Panorama".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                if locked {
                    let view = cx.new(|_| AlreadyRunning);
                    return cx.new(|cx| gpui_component::Root::new(view, window, cx));
                }
                let state = cx.new(|cx| AppState::new(host.clone(), initial, cx));
                if !args.fixtures && !capture_requested {
                    panorama_app::updater::check(state.clone(), cx);
                }
                let quit_state = state.clone();
                cx.on_app_quit(move |cx| {
                    let done = quit_state.update(cx, |state, _| {
                        panorama_app::playback::window::begin_shutdown(state)
                    });
                    let executor = cx.background_executor().clone();
                    panorama_app::playback::window::wait_for_shutdown(done, move |duration| {
                        executor.timer(duration)
                    })
                })
                .detach();
                if args.synthetic_panic {
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(Duration::from_secs(5)).await;
                        panic!("synthetic panic, https://synthetic.test/?token=SYNTH-TOKEN");
                    })
                    .detach();
                }
                let view = cx.new(|cx| AppShell::new(args, state, outcome, window, cx));
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            },
        );
        match result {
            Ok(handle) => {
                if !capture_requested {
                    cx.activate(true);
                }
                if capture_requested {
                    cx.spawn(async move |cx| {
                        cx.background_executor()
                            .timer(Duration::from_secs(80))
                            .await;
                        let _ = startup_outcome.send(Err(
                            "Screenshot timed out waiting for a settled frame".into(),
                        ));
                        let _ = handle.update(cx, |root, window, cx| {
                            if let Ok(shell) = root.view().clone().downcast::<AppShell>() {
                                let state = shell.read(cx).state.clone();
                                panorama_app::playback::window::quit(state, cx);
                            } else {
                                window.remove_window();
                            }
                        });
                    })
                    .detach();
                }
            }
            Err(error) => {
                let error = format!("Cannot open Panorama window: {error}");
                startup_alert::failed(&error);
                let _ = startup_outcome.send(Err(error));
                cx.quit();
            }
        }
    });
    match results.try_recv() {
        Ok(Err(error)) => {
            debug::report(&error);
            ExitCode::FAILURE
        }
        Ok(Ok(())) => ExitCode::SUCCESS,
        Err(_) if screenshot.is_some() => {
            debug::report("Window closed before screenshot completed");
            ExitCode::FAILURE
        }
        Err(_) => ExitCode::SUCCESS,
    }
}

struct AlreadyRunning;
impl gpui::Render for AlreadyRunning {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(panorama_app::theme::Theme::default().canvas)
            .text_color(panorama_app::theme::Theme::default().ink)
            .child("Panorama is already open.")
    }
}
