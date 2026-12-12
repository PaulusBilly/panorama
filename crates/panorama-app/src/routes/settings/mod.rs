mod view;
use crate::{
    device::{Audio, Device},
    playback::{controls, output::Channels},
    routes::player::subtitles::Lang,
    settings_prefs::TorrentProfile,
};
use subtitle_prefs::{FontWeight, Rgb, SubtitlePreferences};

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
    playback::{
        output::{self, Video},
        prefs,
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

#[derive(Clone, Copy)]
enum Action {
    Hardware,
    Adaptive,
    Video(Video),
    Subtitle(Sub),
    Device(Device),
    Channels(Channels),
    Controls(controls::Controls),
    TorrentCache(u64),
    Profile(TorrentProfile),
    Discord,
    Expand(&'static str),
    Cache(u64),
    Choose,
    Import,
    Reset,
    Test,
    Details,
    Log,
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
            this.load(state.read(cx).services.clone(), cx)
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
        let job = services.runtime.clone().spawn_blocking(move || {
            (
                services.settings(),
                prefs::DiscordPort::settings(&*services).map(prefs::DiscordView::from_settings),
                prefs::load(services.store.as_deref()),
                services.store.is_some() && services.data_dir.join("playback.log").is_file(),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |page, cx| {
                if let Ok((settings, discord, player, log)) = result {
                    page.settings = settings;
                    page.discord = discord;
                    page.player = player;
                    page.has_log = log;
                    page.ready = true;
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

    fn save(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Settings)) {
        let mut next = self.settings.clone();
        change(&mut next);
        let Some(services) = self.services.clone() else {
            return;
        };
        if self.saving || next == self.settings {
            return;
        }
        self.saving = true;
        self.error = None;
        let job = services
            .runtime
            .clone()
            .spawn_blocking(move || services.save_settings(&next).map(|()| next));
        cx.spawn(async move |this, cx| {
            let saved = job.await;
            let _ = this.update(cx, |page, cx| {
                page.saving = false;
                if let Ok(Ok(next)) = saved {
                    page.settings = next;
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
            Action::Device(d) => self.save(cx, |s| s.device = d),
            Action::Profile(profile) => self.save(cx, |s| s.torrent_profile = profile),
            Action::TorrentCache(n) => self.save(cx, |s| s.torrent_cache_gib = n),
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
            Action::Adaptive => self.save(cx, |s| s.adaptive = !s.adaptive),
            Action::Cache(size) => self.save(cx, |s| s.cache_gib = size),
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
                            page.save(cx, |s| s.device = device);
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
                                page.save(cx, |s| s.cache_root = Some(root));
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
            Action::Details => self.details = !self.details,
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
