mod sections;
use super::*;
use crate::{
    home_layout::ViewSettings,
    tab_strip,
    theme::{Theme, Typography, caps, focus_ring},
};
use gpui::{Div, Render, Stateful, Window, div, px};

struct Controls<'a, 'b> {
    view: ViewSettings,
    window: &'a Window,
    cx: &'a mut Context<'b, Page>,
    focus: &'a mut HashMap<gpui::SharedString, FocusHandle>,
    expanded: Option<&'static str>,
    disabled: bool,
}

impl Controls<'_, '_> {
    fn click(
        &mut self,
        id: impl Into<gpui::SharedString>,
        label: impl Into<gpui::SharedString>,
        action: Action,
        disabled: bool,
    ) -> Stateful<Div> {
        let view = self.view;
        let enabled = !disabled && !self.disabled;
        let id = id.into();
        let handle = self
            .focus
            .entry(id.clone())
            .or_insert_with(|| self.cx.focus_handle());
        let button = div()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label)
            .flex_none()
            .flex()
            .justify_center()
            .items_center()
            .rounded_full()
            .h(px(36.))
            .label()
            .when(enabled, |b| {
                b.cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .on_click(self.cx.listener(move |page, _, window, cx| match action {
                        Action::Updates => page.updates(window, cx),
                        action => page.act(action, cx),
                    }))
            })
            .when(!enabled, |b| b.opacity(0.45));
        focus_ring(
            button,
            handle,
            view.theme,
            view.active && enabled,
            view.keyboard,
            18.,
            self.window,
        )
    }

    fn pill(
        &mut self,
        id: &'static str,
        label: &'static str,
        action: Action,
        disabled: bool,
    ) -> Stateful<Div> {
        let t = self.view.theme;
        self.click(id, label, action, disabled)
            .px(px(16.))
            .bg(t.glass)
            .child(label)
    }

    fn switch(
        &mut self,
        id: &'static str,
        label: &'static str,
        on: bool,
        action: Action,
    ) -> Stateful<Div> {
        self.switch_if(true, id, label, on, action)
    }

    fn switch_if(
        &mut self,
        enabled: bool,
        id: &'static str,
        label: &'static str,
        on: bool,
        action: Action,
    ) -> Stateful<Div> {
        let t = self.view.theme;
        self.click(id, label, action, !enabled)
            .role(gpui::Role::Switch)
            .aria_toggled(if on {
                gpui::accesskit::Toggled::True
            } else {
                gpui::accesskit::Toggled::False
            })
            .w(px(50.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(px(46.))
                    .h(px(26.))
                    .px(px(4.))
                    .rounded_full()
                    .bg(if on { t.accent } else { t.glass_hover })
                    .when(on, |track| track.justify_end())
                    .child(div().size(px(18.)).rounded_full().bg(t.ink)),
            )
    }

    fn options(
        &mut self,
        items: impl IntoIterator<Item = (&'static str, &'static str, bool, Action)>,
    ) -> Div {
        let t = self.view.theme;
        div()
            .flex()
            .flex_none()
            .rounded_full()
            .p(px(3.))
            .bg(t.surface_strong)
            .children(items.into_iter().map(|(id, label, selected, action)| {
                self.click(id, label, action, false)
                    .aria_selected(selected)
                    .px(px(14.))
                    .text_color(if selected { t.canvas } else { t.ink_muted })
                    .when(selected, |b| b.bg(t.ink))
                    .child(label)
            }))
    }

    fn subtitle(
        &mut self,
        prefs: &subtitle_prefs::SubtitlePreferences,
        field: Field,
        ids: [&'static str; 2],
    ) -> Div {
        let value = prefs.get(field);
        let (min, max) = field.range();
        let bg = self.view.theme.surface_strong;
        let mut step = |index: usize, dir: i32, text: &'static str, disabled: bool| {
            self.click(
                ids[index],
                field.action_label(dir > 0),
                Action::Subtitle(Sub::Step(field, dir)),
                disabled,
            )
            .w(px(36.))
            .heading()
            .child(text)
        };
        div()
            .flex()
            .items_center()
            .bg(bg)
            .rounded_full()
            .child(step(0, -1, "−", value <= min))
            .child(
                div()
                    .label()
                    .w(px(60.))
                    .text_center()
                    .child(field.text(value)),
            )
            .child(step(1, 1, "+", value >= max))
    }
}

fn section(title: &'static str, t: Theme) -> Div {
    div()
        .mt(px(32.))
        .mb(px(12.))
        .label()
        .text_color(t.ink_muted)
        .child(caps(title))
}

/// Settings' Updates row: where this version stands.
#[derive(Default)]
pub(super) struct UpdatesRow {
    pub detail: String,
    /// A newer version is known, so the button shows it instead of checking.
    pub available: bool,
}

impl UpdatesRow {
    fn of(updates: &crate::updater::Updates) -> Self {
        let current = crate::updater::Version::current();
        let status = match (&updates.available, updates.outcome) {
            (Some(available), _) => format!("Panorama {} is out.", available.version),
            (None, _) if updates.checking => "Checking for updates…".into(),
            (None, Some(crate::updater::Outcome::UpToDate)) => "That's the newest version.".into(),
            (None, Some(crate::updater::Outcome::Failed)) => "Couldn't check for updates.".into(),
            (None, None) => "Panorama looks for new versions while it's open.".into(),
        };
        Self {
            detail: format!("You have {current}. {status}"),
            available: updates.available.is_some(),
        }
    }
}

fn row(
    view: ViewSettings,
    title: &'static str,
    detail: impl Into<String>,
    control: impl IntoElement,
) -> Div {
    let detail = detail.into();
    let narrow = view.column().width < 560. && !detail.is_empty();
    div()
        .flex()
        .when(narrow, |row| row.flex_col())
        .when(!narrow, |row| row.items_center())
        .justify_between()
        .gap(px(if narrow { 12. } else { 24. }))
        .py(px(18.))
        .border_b_1()
        .border_color(view.theme.rule)
        .child(
            div()
                .min_w_0()
                .child(div().heading().child(title))
                .when(!detail.is_empty(), |d| {
                    d.child(
                        div()
                            .mt(px(5.))
                            .body()
                            .text_size(px(14.))
                            .text_color(view.theme.ink_muted)
                            .child(detail),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .child(control),
        )
}

/// What the built-in player last reported, for Diagnostics.
#[derive(Default)]
struct Played {
    decoder: Option<String>,
    renderer: Option<String>,
    dropped: panorama_mpv::DroppedFrames,
    test: Option<crate::playback_test::Outcome>,
}

/// What the choice does here; Automatic also names the profile it settled on.
fn performance_text(choice: Choice, view: Option<&performance::View>) -> String {
    match choice {
        Choice::Automatic => match view.filter(|view| view.choice == choice) {
            Some(view) if view.decision.budget != view.decision.profile => format!(
                "Using {}. Low memory reduced the video buffer to {} MiB.",
                view.decision.profile.label(),
                view.decision.video_buffer() >> 20
            ),
            Some(view) => format!(
                "Using {}. {}",
                view.decision.profile.label(),
                view.decision.reason.text()
            ),
            None => "Suits this computer.".into(),
        },
        Choice::Compatibility => {
            "Lighter rendering, smaller buffers and no trailer previews, for older computers."
                .into()
        }
        Choice::Balanced => "Full-quality rendering with moderate buffers.".into(),
        Choice::High => "The largest buffers, and 4K HDR sources first where they play.".into(),
    }
}

fn renderer_name(mpv: &str) -> &'static str {
    match mpv {
        "gpu-next" => "GPU Next",
        "gpu" => "GPU",
        _ => "Other",
    }
}

fn dropped_text(dropped: panorama_mpv::DroppedFrames) -> String {
    match (dropped.output, dropped.decoder) {
        (None, None) => "Not reported".into(),
        (output, decoder) => {
            let count = |frames: Option<u64>| {
                frames.map_or_else(|| "unknown".to_owned(), |frames| frames.to_string())
            };
            format!("{} late · {} skipped", count(output), count(decoder))
        }
    }
}

/// Diagnostics rows for what went wrong reaching addons and the Stremio API, newest first:
/// the cause the network gave, the host and when, so a friend can read out exactly that.
fn connection_problems(
    problems: &[panorama_core::stremio::ConnectionProblem],
) -> Vec<(&'static str, String, String)> {
    if problems.is_empty() {
        return vec![(
            "Addon connections",
            "Problems reaching your addons show here, with the reason the network gave.".to_owned(),
            "No problems".to_owned(),
        )];
    }
    problems
        .iter()
        .enumerate()
        .map(|(index, problem)| {
            let time = chrono::DateTime::<chrono::Local>::from(problem.at).format("%H:%M:%S");
            let repeats = if problem.count > 1 {
                format!(", {} times", problem.count)
            } else {
                String::new()
            };
            (
                if index == 0 {
                    "Last connection problem"
                } else {
                    "Earlier problem"
                },
                format!("{}{repeats}. {}", problem.cause.text(), problem.host),
                time.to_string(),
            )
        })
        .collect()
}

/// Diagnostics rows about the computer: title, detail and value.
fn facts(view: &performance::View) -> [(&'static str, String, String); 6] {
    let unknown = || "Not reported".to_owned();
    let gib = |bytes: u64| format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64);
    let device = &view.device;
    let gpu = device.gpu.as_ref();
    [
        (
            "Performance",
            match view.pressure {
                performance::Pressure::Normal => view.decision.reason.text().to_owned(),
                _ if view.decision.budget != view.decision.profile => format!(
                    "{} Memory is low, so buffers and artwork use less.",
                    view.decision.reason.text()
                ),
                _ => format!("{} Memory is low.", view.decision.reason.text()),
            },
            view.decision.profile.label().to_owned(),
        ),
        (
            "Processor",
            String::new(),
            device
                .cores
                .map_or_else(unknown, |cores| format!("{cores} logical cores")),
        ),
        (
            "System memory",
            view.available_bytes
                .map(|bytes| format!("{} available.", gib(bytes)))
                .unwrap_or_default(),
            device.memory_bytes.map_or_else(unknown, gib),
        ),
        (
            "Graphics",
            [
                gpu.and_then(|gpu| gpu.driver.as_ref())
                    .map(|driver| format!("Driver {driver}.")),
                gpu.and_then(|gpu| gpu.shared_limit)
                    .map(|bytes| format!("Up to {} of shared memory.", gib(bytes))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" "),
            gpu.map_or_else(unknown, |gpu| gpu.name.clone()),
        ),
        (
            "Hardware decoding support",
            "Reported by the system. Individual videos can still need software decoding."
                .to_owned(),
            device.decoders.summary().unwrap_or_else(unknown),
        ),
        (
            "Display",
            "HDR support of the attached displays.".to_owned(),
            match view.hdr {
                Some(true) => "HDR",
                Some(false) => "SDR",
                None => "Unknown or mixed",
            }
            .to_owned(),
        ),
    ]
}

fn memory_text(bytes: Option<u64>) -> String {
    bytes.map_or_else(
        || "Unavailable".into(),
        |n| format!("{:.0} MiB", n as f64 / 1048576.),
    )
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, active, keyboard, reduced) = self
            .shell
            .upgrade()
            .map(|shell| {
                let s = shell.read(cx);
                (
                    s.theme,
                    s.is_current(self.id),
                    s.keyboard_navigation,
                    s.reduced_motion,
                )
            })
            .unwrap_or_default();
        let view = ViewSettings {
            theme,
            active,
            keyboard,
            reduced,
            width: window.viewport_size().width.into(),
            height: window.viewport_size().height.into(),
        };
        let col = view.column();
        let mut tabs = Vec::new();
        for (index, (tab, label)) in [
            (Tab::Playback, "Playback"),
            (Tab::Subtitles, "Subtitles"),
            (Tab::Controls, "Controls"),
            (Tab::Storage, "Streaming"),
            (Tab::Diagnostics, "Diagnostics"),
        ]
        .into_iter()
        .enumerate()
        {
            let focus = self
                .focus
                .entry(label.into())
                .or_insert_with(|| cx.focus_handle());
            tabs.push(
                tab_strip::tab(
                    ("settings-tab", index),
                    index,
                    label,
                    self.tab == tab,
                    &self.slide,
                    focus,
                    view,
                    window,
                )
                .aria_selected(self.tab == tab)
                .on_click(cx.listener(move |page, _, _, cx| page.select(tab, cx))),
            );
        }
        let mut page = div()
            .ml(px(col.left))
            .w(px(col.width))
            .pt(px(56.))
            .pb(px(96.))
            .text_color(theme.ink)
            .child(
                div()
                    .id("settings-title")
                    .role(gpui::Role::Heading)
                    .aria_label("Settings")
                    .display(view.width)
                    .child(caps("Settings")),
            )
            .child(div().mt(px(30.)).child(tab_strip::strip(
                "settings-tabs",
                "Settings",
                col.width,
                view,
                &self.slide,
                window,
                tabs,
            )));
        if let Some(error) = self.error {
            page = page.child(
                div()
                    .id("settings-error")
                    .role(gpui::Role::Alert)
                    .mt(px(20.))
                    .text_color(theme.danger)
                    .child(error),
            );
        }
        let played = self
            .shell
            .upgrade()
            .map(|shell| {
                let state = shell.read(cx).state.read(cx);
                Played {
                    decoder: state.last_decoder.clone(),
                    renderer: state.last_renderer.clone(),
                    dropped: state.last_dropped,
                    test: state.test_result,
                }
            })
            .unwrap_or_default();
        let performance = self
            .services
            .as_ref()
            .map(|services| services.performance.view());
        let capture_end = self.shell.upgrade().is_some_and(|shell| {
            let shell = shell.read(cx);
            let state = shell.state.read(cx);
            (self.report.is_some() && state.report_preview)
                || state.error_reporting_preview.is_some()
                || shell.capture_scrolls()
        });
        let updates = self
            .shell
            .upgrade()
            .map(|shell| UpdatesRow::of(&shell.read(cx).state.read(cx).updates))
            .unwrap_or_default();
        self.torbox_input(window, cx);
        let mut c = Controls {
            view,
            window,
            cx,
            focus: &mut self.focus,
            disabled: self.saving,
            expanded: self.expanded,
        };
        let settings = &self.settings;
        if !self.ready {
            if self.error.is_none() {
                page = page.child(div().mt(px(24.)).body().child("Loading settings…"));
            }
        } else {
            if capture_end {
                self.scroll.scroll_to_bottom();
            }
            let content = match self.tab {
                Tab::Playback => c.playback(settings, &self.player, performance.as_ref()),
                Tab::Subtitles => c.subtitles(&self.player.subtitles),
                Tab::Controls => c.controls(
                    self.player.controls,
                    settings.device,
                    self.discord.as_ref(),
                    &self.links,
                    updates,
                ),
                Tab::Storage => c.storage(settings, self.services.as_deref(), &self.torbox),
                Tab::Diagnostics => {
                    let page = c.diagnostics(
                        &self.speed,
                        self.memory,
                        self.details,
                        self.has_log,
                        played,
                        performance.as_ref(),
                        self.report.as_ref(),
                        self.copied,
                    );
                    page.when_some(self.services.as_ref(), |page, services| {
                        page.child(c.error_reporting(
                            &services.error_reporting,
                            self.error_sample.as_deref(),
                        ))
                    })
                }
            };
            if self.tab == Tab::Subtitles {
                let header = page
                    .pb_0()
                    .flex_none()
                    .child(c.preview(&self.player.subtitles));
                return div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(
                        div()
                            .id("subtitle-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(
                                div()
                                    .ml(px(col.left))
                                    .w(px(col.width))
                                    .pb(px(96.))
                                    .text_color(theme.ink)
                                    .child(content),
                            ),
                    )
                    .into_any_element();
            }
            page = page.child(content);
        }
        div()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(page)
            .into_any_element()
    }
}

impl Controls<'_, '_> {
    fn playback(
        &mut self,
        settings: &Settings,
        player: &prefs::Loaded,
        performance: Option<&performance::View>,
    ) -> Div {
        let view = self.view;
        let theme = view.theme;
        let output = player.output.video;
        let hint = match output {
            Video::Auto => "Panorama adapts HDR films to your display.",
            Video::Sdr => "Maps HDR to SDR if the picture looks washed out or too dark.",
            Video::Hdr if cfg!(target_os = "macos") => {
                "Mac displays with limited HDR brightness use SDR."
            }
            Video::Hdr => "Turn on HDR in Windows display settings.",
        };
        let modes = Video::ALL.map(|v| (v.name(), v.label(), v == output, Action::Video(v)));
        let hardware = self.switch(
            "hardware",
            "Hardware decoding",
            settings.hardware,
            Action::Hardware,
        );
        let profiles = Choice::ALL.map(|choice| {
            (
                match choice {
                    Choice::Automatic => "performance-automatic",
                    Choice::Compatibility => "performance-compatibility",
                    Choice::Balanced => "performance-balanced",
                    Choice::High => "performance-high",
                },
                choice.label(),
                choice == settings.performance,
                Action::Performance(choice),
            )
        });
        let d = settings.device;
        let channels = Channels::ALL.map(|ch| {
            (
                if ch == Channels::Auto {
                    "audio-auto"
                } else {
                    ch.name()
                },
                ch.label(),
                ch == player.output.channels,
                Action::Channels(ch),
            )
        });
        let primary = self.picker(
            "Audio language",
            "",
            d.primary.label(),
            Audio::ALL.map(|a| {
                (
                    a.label().to_string(),
                    Action::Device(Device {
                        primary: a,
                        secondary: if a == Audio::Auto || a == d.secondary {
                            Audio::Auto
                        } else {
                            d.secondary
                        },
                        ..d
                    }),
                )
            }),
        );
        let mut page = div()
            .child(section("Video", theme))
            .child(row(
                view,
                "Performance",
                performance_text(settings.performance, performance),
                self.options(profiles),
            ))
            .child(row(
                view,
                "Hardware decoding",
                "Use the GPU when available. Changes apply to the next video.",
                hardware,
            ))
            .child(row(view, "Video output", hint, self.options(modes)))
            .child(section("Audio", theme))
            .child(primary);
        if d.primary != Audio::Auto {
            let label = |a: Audio| if a == Audio::Auto { "None" } else { a.label() };
            let choices = Audio::ALL.into_iter().filter(|a| *a != d.primary).map(|a| {
                (
                    label(a).to_string(),
                    Action::Device(Device { secondary: a, ..d }),
                )
            });
            page = page.child(self.picker(
                "Fallback language",
                "Used when the preferred track is missing.",
                label(d.secondary),
                choices,
            ));
        }
        let players = self.options([
            (
                "native",
                "Panorama",
                !d.vlc,
                Action::Device(Device { vlc: false, ..d }),
            ),
            (
                "vlc",
                "VLC",
                d.vlc,
                Action::Device(Device { vlc: true, ..d }),
            ),
        ]);
        let defaults = Device::default();
        let reset = Device {
            cache_seconds: defaults.cache_seconds,
            pause_wait: defaults.pause_wait,
            ..d
        };
        let config = div()
            .flex()
            .gap(px(8.))
            .child(self.pill("mpv-reset", "Reset", Action::Device(reset), d == reset))
            .child(self.pill("mpv-import", "Import", Action::Import, false));
        let ahead = self.seconds(
            "Read ahead",
            &format!(
                "Target duration in memory, up to {} MiB with this performance setting.",
                performance.map_or(128, |view| view.decision.video_buffer() >> 20)
            ),
            d.cache_seconds,
            &[15, 30, 60, 120, 300],
            |n| {
                Action::Device(Device {
                    cache_seconds: n,
                    ..d
                })
            },
        );
        let resume = self.seconds(
            "Resume after buffering",
            "Wait for this much video before resuming.",
            d.pause_wait,
            &[1, 2, 3, 5, 10],
            |n| Action::Device(Device { pause_wait: n, ..d }),
        );
        page.child(row(
            view,
            "Audio channels",
            "Choose a layout your speakers support.",
            self.options(channels),
        ))
        .child(section("Player", theme))
        .child(row(
            view,
            "External player",
            "Keep Panorama open while watching in VLC. Watch parties always use Panorama.",
            players,
        ))
        .child(section("Advanced · mpv", theme))
        .child(row(
            view,
            "Custom mpv config",
            "Import a file containing only cache-secs (15–300) and cache-pause-wait (1–10).",
            config,
        ))
        .child(ahead)
        .child(resume)
    }

    #[allow(clippy::too_many_arguments)]
    fn diagnostics(
        &mut self,
        speed: &Speed,
        memory: Memory,
        details: bool,
        has_log: bool,
        played: Played,
        performance: Option<&performance::View>,
        report: Option<&Report>,
        copied: bool,
    ) -> Div {
        let view = self.view;
        let theme = view.theme;
        let (detail, label) = match speed {
            Speed::Idle => (
                "Downloads 10 MB from Cloudflare. Your streaming provider may be slower."
                    .to_owned(),
                "Run test",
            ),
            Speed::Running => ("Downloading 10 MB from Cloudflare…".to_owned(), "Testing…"),
            Speed::Done(rate) => (
                format!("{rate:.1} Mbps from Cloudflare. Your streaming provider may be slower."),
                "Test again",
            ),
            Speed::Failed => (
                "Cloudflare didn’t finish the test. Check your connection and try again."
                    .to_owned(),
                "Retry",
            ),
        };
        let (gpu, help) = if cfg!(target_os = "macos") {
            (
                "Shared".into(),
                "Apple silicon shares memory between the CPU and GPU.",
            )
        } else {
            (
                memory_text(memory.gpu_bytes),
                "Local GPU memory reported by Windows. It can overlap with RAM.",
            )
        };
        let test = self.pill("test", label, Action::Test, matches!(speed, Speed::Running));
        let expand = self
            .pill(
                "details",
                if details {
                    "Hide details"
                } else {
                    "Show details"
                },
                Action::Details,
                false,
            )
            .aria_expanded(details);
        let play = self.pill(
            "play-test",
            if played.test.is_some() {
                "Play again"
            } else {
                "Play clip"
            },
            Action::Play,
            false,
        );
        let preview = self
            .pill(
                "report",
                if report.is_some() {
                    "Refresh"
                } else {
                    "Preview"
                },
                Action::Preview,
                false,
            )
            .aria_expanded(report.is_some());
        let report = report.map(|report| self.report(report, copied));
        let problems = connection_problems(&panorama_core::stremio::recent_problems());
        let mut page = div()
            .child(section("Connection", theme))
            .child(row(view, "Download speed", detail, test))
            .children(problems.into_iter().map(|(title, detail, value)| {
                row(view, title, detail, div().body().child(value))
            }))
            .child(section("Playback", theme))
            .child(row(
                view,
                "Test playback",
                played.test.map_or(
                    "Plays a six-second generated clip in the built-in player. Uses no network and isn’t added to your history.",
                    |outcome| outcome.text(),
                ),
                play,
            ))
            .child(row(
                view,
                "Video decoder",
                if played.decoder.is_some() {
                    "Last reported by the built-in player since Panorama opened."
                } else {
                    "Play a video in Panorama to see which decoder it uses."
                },
                div()
                    .body()
                    .child(played.decoder.unwrap_or_else(|| "Not reported".into())),
            ))
            .child(row(
                view,
                "Renderer",
                performance.and_then(|view| view.replaced).map_or(
                    "Draws the decoded video.".to_owned(),
                    |failed| {
                        format!(
                            "{} couldn’t start, so Panorama switched.",
                            renderer_name(failed.mpv())
                        )
                    },
                ),
                div().body().child(
                    played
                        .renderer
                        .as_deref()
                        .map_or("Not reported", renderer_name),
                ),
            ))
            .child(row(
                view,
                "Dropped frames",
                "Late to the screen and skipped by the decoder, in the last video.",
                div().body().child(dropped_text(played.dropped)),
            ))
            .when_some(performance, |page, performance| {
                page.child(section("This computer", theme))
                    .children(facts(performance).map(|(title, detail, value)| {
                        row(view, title, detail, div().body().child(value))
                    }))
            })
            .child(section("Panorama memory", theme))
            .child(row(
                view,
                "RAM",
                "Resident memory for this app, updated every three seconds.",
                div().body().child(memory_text(memory.ram_bytes)),
            ))
            .child(row(view, "GPU memory", help, div().body().child(gpu)))
            .child(section("Troubleshooting", theme))
            .child(row(
                view,
                "Playback report",
                "Timings, transport and errors from your last five plays. Kept on this computer until Panorama closes.",
                preview,
            ))
            .children(report)
            .child(row(
                view,
                "Developer details",
                "Version and local playback logs.",
                expand,
            ));
        if details {
            let log = if has_log {
                "Buffer levels, download rates and retries. No stream URLs or titles."
            } else {
                "No playback log yet. Play a stream to record diagnostics."
            };
            let show = self.pill("log", "Show in folder", Action::Log, !has_log);
            page = page
                .child(row(
                    view,
                    "Panorama",
                    std::env::consts::OS,
                    div().body().child(env!("CARGO_PKG_VERSION")),
                ))
                .child(row(view, "Playback log", log, show));
        }
        page
    }
}

impl Controls<'_, '_> {
    /// Exactly what Copy report copies.
    fn report(&mut self, report: &Report, copied: bool) -> Div {
        let theme = self.view.theme;
        let narrow = self.view.column().width < 560.;
        let copy = self.pill(
            "copy-report",
            if copied { "Copied" } else { "Copy report" },
            Action::Copy,
            false,
        );
        let close = self.pill("close-report", "Close", Action::Close, false);
        let sections = report.sections.iter().enumerate().map(|(index, section)| {
            div()
                .when(index > 0, |group| group.mt(px(20.)))
                .child(div().label().mb(px(6.)).child(section.title.clone()))
                .children(preview_rows(&section.rows, narrow, theme))
        });
        let preview = preview_box("report-preview", "Playback report", theme)
            .children(sections)
            .when(report.sections.len() < 2, |preview| {
                preview.child(
                    div()
                        .mt(px(20.))
                        .text_color(theme.ink_muted)
                        .child("No plays yet. Play a film or the test clip, then refresh."),
                )
            });
        preview_footer(
            preview,
            "No titles, links, names or addresses.",
            [copy, close],
            theme,
        )
    }

    fn error_reporting(
        &mut self,
        reporting: &Reporting,
        sample: Option<&[(&'static str, String)]>,
    ) -> Div {
        let view = self.view;
        let theme = view.theme;
        let consent = reporting.consent();
        let available = reporting.available();
        let reports = self.switch_if(
            available,
            "error-reports",
            "Send error reports",
            consent.errors,
            Action::ErrorReports,
        );
        let timing = self.switch_if(
            consent.errors,
            "performance-samples",
            "Share performance samples",
            consent.performance,
            Action::PerformanceSamples,
        );
        let sample = sample.filter(|_| !consent.errors).map(|rows| {
            let narrow = view.column().width < 560.;
            let enable = self.pill(
                "allow-error-reports",
                "Enable reporting",
                Action::AllowErrorReports,
                false,
            );
            let cancel = self.pill("close-error-sample", "Cancel", Action::CloseSample, false);
            let preview = preview_box("error-sample", "Sample error report", theme)
                .child(div().label().mb(px(6.)).child("Sample error report"))
                .children(preview_rows(rows, narrow, theme));
            preview_footer(
                preview,
                "Crash reports include the code location. Sentry may infer your approximate location from your IP address.",
                [enable, cancel],
                theme,
            )
        });
        div()
            .child(section("Error reporting", theme))
            .child(row(
                view,
                "Send error reports",
                if available {
                    "Share technical failures with Sentry. Titles, links and account details stay private."
                } else {
                    "Unavailable. This build of Panorama has nowhere to send reports."
                },
                reports,
            ))
            .children(sample)
            .child(row(
                view,
                "Share performance samples",
                "Include timing for 5% of playback sessions.",
                timing,
            ))
    }
}

fn preview_rows(
    rows: &[(&'static str, String)],
    narrow: bool,
    theme: Theme,
) -> impl Iterator<Item = Div> {
    rows.iter().map(move |(label, value)| {
        div()
            .flex()
            .gap(px(16.))
            .py(px(3.))
            .child(
                div()
                    .flex_none()
                    .w(px(if narrow { 140. } else { 200. }))
                    .text_color(theme.ink_muted)
                    .child(*label),
            )
            .child(div().flex_1().min_w_0().child(value.clone()))
    })
}

fn preview_box(id: &'static str, label: &'static str, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .role(gpui::Role::Document)
        .aria_label(label)
        .mt(px(18.))
        .max_h(px(360.))
        .overflow_y_scroll()
        .border_1()
        .border_color(theme.rule)
        .p(px(16.))
        .body()
        .text_size(px(14.))
}

/// A preview over its note and buttons.
fn preview_footer(
    preview: Stateful<Div>,
    note: &'static str,
    buttons: [Stateful<Div>; 2],
    theme: Theme,
) -> Div {
    div()
        .border_b_1()
        .border_color(theme.rule)
        .pb(px(18.))
        .child(preview)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .mt(px(12.))
                .child(
                    div()
                        .max_w_full()
                        .body()
                        .text_size(px(14.))
                        .text_color(theme.ink_muted)
                        .child(note),
                )
                .child(div().flex().gap(px(10.)).children(buttons)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_problems_name_the_cause_and_host_newest_first() {
        use panorama_core::stremio::{Cause, ConnectionProblem};
        assert_eq!(connection_problems(&[])[0].2, "No problems");
        let problem = |cause, count| ConnectionProblem {
            host: "aiostreams.elfhosted.com".into(),
            cause,
            at: std::time::SystemTime::now(),
            count,
        };
        let rows = connection_problems(&[problem(Cause::Reset, 3), problem(Cause::RateLimited, 1)]);
        assert_eq!(rows[0].0, "Last connection problem");
        assert_eq!(
            rows[0].1,
            "Connection cut off midway, 3 times. aiostreams.elfhosted.com"
        );
        assert_eq!(rows[1].0, "Earlier problem");
        assert!(rows[1].1.starts_with("Too many requests"));
    }

    #[test]
    fn automatic_explains_a_temporary_buffer_reduction() {
        let current = performance::Current::default();
        current.sampled(performance::Sample {
            pressure: Some(performance::Pressure::Critical),
            ..Default::default()
        });
        let view = current.view();
        let detail = performance_text(Choice::Automatic, Some(&view));
        assert!(detail.contains("Balanced"));
        assert!(detail.contains("64 MiB"));
        current.choose(Choice::High, true);
        assert!(!performance_text(Choice::High, Some(&current.view())).contains("64 MiB"));
    }

    #[test]
    fn unavailable_is_distinct_from_zero_usage() {
        assert_eq!(memory_text(None), "Unavailable");
        assert_eq!(memory_text(Some(0)), "0 MiB");
        assert_eq!(memory_text(Some(3 << 20)), "3 MiB");
    }
}
