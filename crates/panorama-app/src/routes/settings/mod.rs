mod torbox;
mod view;
use crate::{
    device::{Audio, Device},
    performance::{self, Choice},
    playback::{controls, output::Channels, source_prefs::SourcePrefs},
    routes::player::subtitles::Lang,
    settings_prefs::TorrentProfile,
};
use subtitle_prefs::{FontWeight, Rgb, SubtitlePreferences};
use torbox::{TorBoxAction, TorBoxRow};

#[derive(Clone, Copy)]
enum Sub {
    Primary(Option<Lang>),
    Secondary(Option<Lang>),
    Filter,
    Ass,
    Weight(FontWeight),
    Text(Rgb),
    Background(Option<Rgb>),
    Edge(Rgb),
    Step(Field, i32),
}
impl Sub {
    fn apply(self, p: &mut SubtitlePreferences) {
        match self {
            Self::Primary(lang) => {
                if p.language != lang {
                    p.source = None;
                }
                p.language = lang;
                if lang.is_none() || lang == p.secondary_language {
                    p.secondary_language = None;
                }
                if lang.is_none() {
                    p.preferred_only = false;
                }
            }
            Self::Secondary(lang) => p.secondary_language = lang,
            Self::Filter => p.preferred_only = !p.preferred_only,
            Self::Ass => p.style_ass = !p.style_ass,
            Self::Weight(w) => p.font_weight = w,
            Self::Text(color) => p.text_color = color,
            Self::Edge(color) => {
                p.outline_color = color;
                if p.outline == 0. {
                    p.outline = 1.;
                }
            }
            Self::Background(None) => p.box_opacity = 0.,
            Self::Background(Some(color)) => {
                p.box_color = color;
                if p.box_opacity == 0. {
                    p.box_opacity = 75.;
                }
            }
            Self::Step(field, dir) => p.step(field, dir),
        }
    }
}

use crate::{
    app::AppShell,
    app_state::AppState,
    error_reporting::{Consent, Reporting},
    playback::{
        output::{self, Video},
        prefs,
        report::{Machine, Report},
        subtitle_prefs::{self, Field},
    },
    router::SettingsTab as Tab,
    services::{Job, Services},
    settings_metrics::{self, Memory},
    settings_prefs::Settings,
    tab_strip::Slide,
};
use gpui::{
    Context, Entity, FocusHandle, PathPromptOptions, ScrollHandle, Task, WeakEntity, prelude::*,
};
use std::{collections::HashMap, sync::Arc, time::Duration};

#[derive(Clone)]
enum Action {
    Hardware,
    CompatibleVideo,
    Performance(Choice),
    Video(Video),
    Subtitle(Sub),
    Device(Device),
    Channels(Channels),
    Controls(controls::Controls),
    TorrentCache(u64),
    Profile(TorrentProfile),
    Sources(SourcePrefs),
    Discord,
    /// Make `stremio://` and `magnet:` links open here, or give them back.
    OpenLinks,
    Expand(&'static str),
    Cache(u64),
    Choose,
    Import,
    Reset,
    Test,
    Details,
    Log,
    /// Show the playback report, or bring the one shown up to date.
    Preview,
    Copy,
    Close,
    Play,
    /// Turn error reports off, or show what one holds before turning them on.
    ErrorReports,
    AllowErrorReports,
    CloseSample,
    PerformanceSamples,
    TorBox(TorBoxAction),
    ShareFiles,
    ShareLimit(u32),
    /// Opens the update dialog, checking first when no update is known.
    Updates,
}

/// Whether `stremio://` and `magnet:` links open in Panorama, as the system last said.
#[derive(Default, Clone)]
pub(super) struct LinksRow {
    pub(super) on: bool,
    pub(super) busy: bool,
    pub(super) error: Option<String>,
}

#[derive(Default)]
enum Speed {
    #[default]
    Idle,
    Running,
    Done(f64),
    Failed,
}

pub(super) struct Page {
    shell: WeakEntity<AppShell>,
    id: u64,
    tab: Tab,
    slide: Slide,
    scroll: ScrollHandle,
    focus: HashMap<gpui::SharedString, FocusHandle>,
    expanded: Option<&'static str>,
    discord: Option<prefs::DiscordView>,
    links: LinksRow,
    services: Option<Arc<Services>>,
    settings: Settings,
    player: prefs::Loaded,
    ready: bool,
    saving: bool,
    error: Option<&'static str>,
    memory: Memory,
    monitor: Option<Task<()>>,
    speed: Speed,
    test: Option<Task<()>>,
    details: bool,
    has_log: bool,
    report: Option<Report>,
    /// The report shown is on the clipboard.
    copied: bool,
    /// What an error report holds, shown before any is allowed.
    error_sample: Option<Vec<(&'static str, String)>>,
    torbox: TorBoxRow,
}

impl Page {
    pub(super) fn new(
        tab: Tab,
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        id: u64,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&state, |this, state, cx| {
            this.load(state.read(cx).services.clone(), cx);
            cx.notify();
        })
        .detach();
        if let Some(shell) = shell.upgrade() {
            cx.observe(&shell, |_, _, cx| cx.notify()).detach();
        }
        let state_ref = state.read(cx);
        let mut page = Self {
            shell,
            id,
            tab,
            slide: Default::default(),
            scroll: Default::default(),
            focus: Default::default(),
            expanded: None,
            discord: None,
            links: LinksRow::default(),
            services: None,
            settings: Default::default(),
            player: Default::default(),
            ready: false,
            saving: false,
            error: state_ref
                .runtime_error
                .as_ref()
                .map(|_| "Settings are unavailable. Restart Panorama to try again."),
            memory: Default::default(),
            monitor: None,
            speed: Default::default(),
            test: None,
            details: false,
            has_log: false,
            report: None,
            copied: false,
            error_sample: None,
            torbox: TorBoxRow::default(),
        };
        page.load(state_ref.services.clone(), cx);
        page
    }

    fn load(&mut self, services: Option<Arc<Services>>, cx: &mut Context<Self>) {
        let Some(services) = services else { return };
        if self.services.is_some() {
            return;
        }
        self.error = None;
        self.services = Some(services.clone());
        self.load_torbox();
        let job = services.runtime.clone().spawn_blocking(move || {
            (
                services.settings(),
                prefs::DiscordPort::settings(&*services).map(prefs::DiscordView::from_settings),
                prefs::load(services.store.as_deref()),
                services.store.is_some() && services.data_dir.join("playback.log").is_file(),
                crate::link_handler::opens_links(),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |page, cx| {
                if let Ok((settings, discord, player, log, links)) = result {
                    page.links.on = links;
                    page.settings = settings;
                    page.discord = discord;
                    page.player = player;
                    page.has_log = log;
                    page.ready = true;
                    if page.shell.upgrade().is_some_and(|shell| {
                        shell.read(cx).state.read(cx).diagnostics.report_preview
                    }) {
                        page.preview(cx);
                    }
                    if let Some(services) = &page.services
                        && page.shell.upgrade().is_some_and(|shell| {
                            shell
                                .read(cx)
                                .state
                                .read(cx)
                                .diagnostics
                                .error_reporting_preview
                                == Some(true)
                        })
                    {
                        page.error_sample = Some(services.error_reporting.sample());
                    }
                    page.monitor(cx);
                } else {
                    page.error = Some("Couldn’t load settings. Reopen this page to try again.");
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.expanded = None;
        let _ = self.shell.update(cx, |shell, _| {
            shell.retitle(self.id, crate::router::Route::Settings(tab));
        });
        self.scroll.set_offset(Default::default());
        self.monitor(cx);
        cx.notify();
    }

    fn monitor(&mut self, cx: &mut Context<Self>) {
        self.monitor = None;
        if self.tab != Tab::Diagnostics {
            return;
        }
        let Some(services) = &self.services else {
            return;
        };
        let runtime = services.runtime.clone();
        self.monitor = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(sample) = runtime.spawn_blocking(settings_metrics::memory).await else {
                    break;
                };
                if this
                    .update(cx, |page, cx| {
                        page.memory = sample;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        }));
    }

    /// Takes the report as it stands, with the memory reading made off the main thread.
    fn preview(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let reading = services
            .runtime
            .clone()
            .spawn_blocking(settings_metrics::memory);
        cx.spawn(async move |this, cx| {
            let memory = reading.await.unwrap_or_default();
            let machine = Machine::new(&services.performance.view(), memory);
            let report = services.reports.report(Some(&machine));
            let _ = this.update(cx, |page, cx| {
                page.report = Some(report);
                page.copied = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>, change: impl Fn(&mut Settings) + Send + 'static) {
        let mut preview = self.settings.clone();
        change(&mut preview);
        let Some(services) = self.services.clone() else {
            return;
        };
        if self.saving || preview == self.settings {
            return;
        }
        self.saving = true;
        self.error = None;
        let job = services
            .runtime
            .clone()
            .spawn_blocking(move || services.update_settings(change));
        cx.spawn(async move |this, cx| {
            let saved = job.await;
            let _ = this.update(cx, |page, cx| {
                page.saving = false;
                if let Ok(Ok(next)) = saved {
                    let sources = next.sources.clone();
                    let limited = page.settings.share_mbps != next.share_mbps;
                    page.settings = next;
                    // Film pages left open pick again by the new preferences.
                    let _ = page.shell.update(cx, |shell, cx| {
                        shell.state.update(cx, |state, cx| {
                            let updated = if state.sources.saving_orders {
                                let mut merged = state.sources.prefs.clone();
                                merged.choose(sources);
                                merged
                            } else {
                                sources
                            };
                            if state.sources.prefs != updated {
                                state.sources.prefs = updated;
                                cx.notify();
                            }
                            if limited {
                                state.share_as_set();
                            }
                        })
                    });
                } else {
                    page.error = Some(
                        "Couldn’t save settings. Check the cache drive or choose another folder.",
                    );
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The live choice is the one shown, so a page left open elsewhere can't bring back an
    /// old one.
    fn allow_reports(&mut self, cx: &mut Context<Self>, next: Consent) {
        let Some(services) = self.services.clone() else {
            return;
        };
        self.saving = true;
        self.error = None;
        self.error_sample = None;
        let job = services.runtime.clone().spawn_blocking(move || {
            services
                .error_reporting
                .set(services.store.as_deref(), next)
        });
        cx.spawn(async move |this, cx| {
            let saved = matches!(job.await, Ok(Ok(())));
            let _ = this.update(cx, |page, cx| {
                page.saving = false;
                if !saved {
                    page.error = Some(if next.errors {
                        "Couldn’t save your error reporting choice. Try again."
                    } else {
                        "Error reporting is off until you close Panorama, but the choice wasn’t saved. Select the switch to try again."
                    });
                    page.scroll.set_offset(Default::default());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Check for updates, or See what's new once one is known.
    fn updates(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        shell.update(cx, |shell, cx| {
            let known = shell.state.read(cx).updates.available.is_some();
            shell.open_update(!known, window, cx);
        });
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        if !self.ready || self.saving {
            return;
        }
        let expanded = self.expanded.take();
        match action {
            Action::Expand(id) => self.expanded = (expanded != Some(id)).then_some(id),
            Action::TorBox(action) => self.torbox(action, cx),
            Action::Discord => {
                let Some(view) = self.discord.as_mut() else {
                    return;
                };
                if !view.begin_toggle() {
                    return;
                }
                let job = prefs::toggle_discord(&services.runtime, services.clone(), !view.enabled);
                cx.spawn(async move |this, cx| {
                    let result = job
                        .await
                        .unwrap_or_else(|_| Err(std::io::Error::other("Discord unavailable")));
                    let _ = this.update(cx, |page, cx| {
                        if let Some(d) = &page.discord {
                            page.discord = Some(d.finished(result));
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Action::OpenLinks => {
                if self.links.busy {
                    return;
                }
                self.links.busy = true;
                self.links.error = None;
                let on = !self.links.on;
                let data_dir = services.data_dir.clone();
                let job = services.runtime.spawn_blocking(move || {
                    use crate::link_handler::{opens_links, opens_some_links, set_opens_links};
                    let result = set_opens_links(on, &data_dir);
                    // Still on while one kind couldn't go back, so another click tries that again
                    // rather than take the other back.
                    let now = if on {
                        opens_links()
                    } else {
                        opens_some_links()
                    };
                    (now, result.err())
                });
                cx.spawn(async move |this, cx| {
                    let (on, error) = job
                        .await
                        .unwrap_or((!on, Some("Panorama couldn't change this".into())));
                    let _ = this.update(cx, |page, cx| {
                        page.links = LinksRow {
                            on,
                            busy: false,
                            error,
                        };
                        cx.notify();
                    });
                })
                .detach();
            }
            Action::Device(d) => self.save(cx, move |s| s.device = d),
            Action::Sources(sources) => self.save(cx, move |s| s.sources.choose(sources.clone())),
            Action::ShareFiles => self.save(cx, |s| s.share_files = !s.share_files),
            Action::ShareLimit(mbps) => self.save(cx, move |s| s.share_mbps = mbps),
            Action::Profile(profile) => self.save(cx, move |s| s.torrent_profile = profile),
            Action::TorrentCache(n) => self.save(cx, move |s| s.torrent_cache_gib = n),
            Action::Controls(c) => {
                self.player.controls = c;
                if let Some(w) = &services.prefs_writer {
                    w.save(controls::KEY, c.to_bytes());
                }
            }
            Action::Channels(channels) => {
                self.player.output.channels = channels;
                if let Some(w) = &services.prefs_writer {
                    w.save(output::KEY, self.player.output.to_bytes());
                }
            }
            Action::Hardware => self.save(cx, |s| s.hardware = !s.hardware),
            Action::CompatibleVideo => self.save(cx, |s| s.compatible_video = !s.compatible_video),
            Action::Performance(choice) => self.save(cx, move |s| s.performance = choice),
            Action::Cache(size) => self.save(cx, move |s| s.cache_gib = size),
            Action::Reset => self.save(cx, |s| s.cache_root = None),
            Action::Import => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Import mpv.conf".into()),
                });
                let device = self.settings.device;
                cx.spawn(async move |this, cx| {
                    let imported = match paths.await {
                        Ok(Ok(Some(mut paths))) => {
                            let Some(path) = paths.pop() else { return };
                            services
                                .runtime
                                .spawn_blocking(move || device.import(&path))
                                .await
                                .ok()
                                .flatten()
                        }
                        Ok(Ok(None)) => return,
                        _ => None,
                    };
                    let _ = this.update(cx, |page, cx| {
                        if let Some(device) = imported {
                            page.error = None;
                            page.save(cx, move |s| s.device = device);
                        } else {
                            page.error = Some(
                                "Couldn’t import mpv.conf. Use only cache-secs (15–300) and cache-pause-wait (1–10).",
                            );
                            page.scroll.set_offset(Default::default());
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Action::Choose => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Choose cache folder".into()),
                });
                cx.spawn(async move |this, cx| {
                    let paths = paths.await;
                    let _ = this.update(cx, |page, cx| match paths {
                        Ok(Ok(Some(mut paths))) => {
                            if let Some(root) = paths.pop() {
                                page.save(cx, move |s| s.cache_root = Some(root.clone()));
                            }
                        }
                        Ok(Ok(None)) => {}
                        _ => {
                            page.error = Some("Couldn’t open the folder picker. Try again.");
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Action::Video(video) => {
                self.player.output.video = video;
                if let Some(writer) = &services.prefs_writer {
                    writer.save(output::KEY, self.player.output.to_bytes());
                }
            }
            Action::Subtitle(change) => {
                change.apply(&mut self.player.subtitles);
                if let Some(writer) = &services.prefs_writer {
                    writer.save(subtitle_prefs::KEY, self.player.subtitles.to_bytes());
                }
            }
            Action::Preview => self.preview(cx),
            Action::Copy => {
                if let Some(report) = &self.report {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(report.text()));
                    self.copied = true;
                }
            }
            Action::Close => self.report = None,
            Action::ErrorReports => {
                let reporting = &services.error_reporting;
                if reporting.consent().errors || reporting.unsaved() {
                    self.allow_reports(cx, Consent::default());
                } else if reporting.available() {
                    self.error_sample = match self.error_sample {
                        Some(_) => None,
                        None => Some(reporting.sample()),
                    };
                }
            }
            // Only from the sample, so nobody turns this on without having seen one.
            Action::AllowErrorReports if self.error_sample.is_some() => self.allow_reports(
                cx,
                Consent {
                    errors: true,
                    performance: false,
                },
            ),
            Action::AllowErrorReports => {}
            Action::CloseSample => self.error_sample = None,
            Action::PerformanceSamples => {
                if services.error_reporting.consent().errors {
                    self.allow_reports(cx, services.error_reporting.performance_toggled());
                }
            }
            Action::Play => {
                let output = self.player.output.clone();
                let _ = self
                    .shell
                    .update(cx, |shell, cx| shell.start_playback_test(output, cx));
            }
            Action::Details => self.details = !self.details,
            Action::Updates => {}
            Action::Log => cx.reveal_path(&services.data_dir.join("playback.log")),
            Action::Test => {
                if matches!(self.speed, Speed::Running) {
                    return;
                }
                self.speed = Speed::Running;
                let mut job = Job(services.runtime.spawn(settings_metrics::speed()));
                self.test = Some(cx.spawn(async move |this, cx| {
                    let result = (&mut job.0).await;
                    let _ = this.update(cx, |page, cx| {
                        page.speed = match result {
                            Ok(Ok(mbps)) => Speed::Done(mbps),
                            _ => Speed::Failed,
                        };
                        cx.notify();
                    });
                }));
            }
        }
        cx.notify();
    }
}
