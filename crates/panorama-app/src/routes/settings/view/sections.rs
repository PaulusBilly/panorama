use super::*;
use crate::a11y::Spoken;
use crate::playback::source_prefs::{HdrFilter, Order, SourcePrefs};
use crate::playback::subtitle_render::{Appearance, bottom_inset};
use crate::playback::traits::Language;
use crate::theme::space;
use crate::ui;

impl Controls<'_, '_> {
    pub(super) fn picker(
        &mut self,
        title: &'static str,
        detail: &str,
        value: &str,
        choices: impl IntoIterator<Item = (String, Action)>,
    ) -> Div {
        let view = self.view;
        let t = view.theme;
        let open = self.expanded == Some(title);
        let button = self
            .click(
                title,
                format!("{title}, {value}"),
                Action::Expand(title),
                false,
                Hover::Glass,
            )
            .aria_expanded(open)
            .bg(t.glass)
            .w(px(172.))
            .justify_between()
            .pl(space::LG)
            .pr(space::LG)
            .gap(space::MD)
            .child(div().min_w_0().truncate().child(value.to_owned()))
            .child(
                gpui::svg()
                    .path(if open {
                        "arrow-up.svg"
                    } else {
                        "chevron-down-thin.svg"
                    })
                    .size(px(14.))
                    .flex_shrink_0()
                    .text_color(t.ink_muted),
            );
        let mut group = div().child(row(view, title, detail, button));
        if open {
            group = group.child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(space::SM)
                    .py(space::MD)
                    .children(choices.into_iter().map(|(label, action)| {
                        let selected = label == value;
                        self.click(
                            format!("{title}-{label}"),
                            format!("{title}, {label}"),
                            action,
                            false,
                            if selected { Hover::Own } else { Hover::Glass },
                        )
                        .choice(selected)
                        .px(space::MD)
                        .bg(t.glass)
                        .when(selected, |b| b.bg(t.ink).text_color(t.canvas))
                        .child(label)
                    })),
            );
        }
        group
    }
    pub(super) fn seconds(
        &mut self,
        title: &'static str,
        detail: &str,
        value: u32,
        values: &[u32],
        action: impl Fn(u32) -> Action,
    ) -> Div {
        let label = |n| format!("{n} s");
        self.picker(
            title,
            detail,
            &label(value),
            values.iter().map(|&n| (label(n), action(n))),
        )
    }
    pub(super) fn storage(
        &mut self,
        s: &Settings,
        services: Option<&Services>,
        torbox: &super::super::TorBoxRow,
    ) -> Div {
        let view = self.view;
        let t = view.theme;
        let path = match services {
            Some(service) if service.store.is_some() || s.cache_root.is_some() => {
                s.cache_dir(&service.data_dir).display().to_string()
            }
            _ => "Panorama app data".into(),
        };
        let mut buttons = div().flex().gap(space::SM);
        if s.cache_root.is_some() {
            buttons = buttons.child(self.pill("reset", "Use default", Action::Reset, false));
        }
        buttons = buttons.child(self.pill("choose", "Choose folder", Action::Choose, false));
        let label = |n| {
            if n == 0 {
                "Infinite".to_string()
            } else {
                format!("{n} GiB")
            }
        };
        let sizes = |action: fn(u64) -> Action| {
            [1, 2, 4, 5, 8, 10, 16, 50, 100, 200, 0].map(|n| (label(n), action(n)))
        };
        use TorrentProfile::*;
        let profiles = [
            ("default", "Default", Default),
            ("soft", "Soft", Soft),
            ("fast", "Fast", Fast),
            ("ultra", "Ultra Fast", UltraFast),
        ]
        .map(|(id, name, p)| (id, name, s.torrent_profile == p, Action::Profile(p)));
        let streams = self.picker(
            "Stream cache",
            "Space for direct video streams.",
            &label(s.cache_gib),
            sizes(Action::Cache),
        );
        let torrents = self.picker(
            "Torrent cache",
            "Allow enough space for the entire video file.",
            &label(s.torrent_cache_gib),
            sizes(Action::TorrentCache),
        );
        let note=div().mt(space::LG).body().text_color(t.ink_muted).max_w(px(670.)).child(
            "Infinite leaves 1 GiB free on the drive. Changes apply to the next video. Existing files stay in place. If the drive is disconnected, Panorama uses app storage."
        );
        div()
            .child(self.sources(&s.sources))
            .child(section("Downloads"))
            .child(row(
                view,
                "Torrent profile",
                "Faster profiles allow more peers and may use more bandwidth.",
                self.options("Torrent profile", profiles),
            ))
            .child(section("Disk cache"))
            .child(row(view, "Cache location", path, buttons))
            .child(streams)
            .child(torrents)
            .child(note)
            .child(section("Watch party"))
            .child(self.torbox(torbox))
            .child(self.sharing(s))
    }

    /// Streaming a video file of one's own to a party, straight between computers.
    fn sharing(&mut self, s: &Settings) -> Div {
        let view = self.view;
        let switch = self.switch(
            "share-files",
            "Share video files",
            s.share_files,
            Action::ShareFiles,
        );
        let speed = |mbps| match mbps {
            0 => "No limit".to_string(),
            mbps => format!("{mbps} Mbps"),
        };
        div()
            .child(row(
                view,
                "Share video files",
                "Experimental. Adds a button to your watch party that streams a video from this \
                 computer to friends. They need no account.",
                switch,
            ))
            .child(self.picker(
                "Upload limit",
                "The most Panorama sends friends of a shared video, yours or one you pass on.",
                &speed(s.share_mbps),
                [10, 20, 50, 100, 0].map(|mbps| (speed(mbps), Action::ShareLimit(mbps))),
            ))
            .when(cfg!(windows), |section| {
                section.child(
                    div()
                        .mt(space::LG)
                        .body()
                        .text_color(view.theme.ink_muted)
                        .max_w(px(670.))
                        .child(
                            "Windows Firewall may ask once whether Panorama can use your network. \
                             Allow it so friends can connect to you directly.",
                        ),
                )
            })
    }

    /// Which source Play starts with, and which ones it leaves out.
    fn sources(&mut self, prefs: &SourcePrefs) -> Div {
        let view = self.view;
        let order = self.picker(
            "Play first",
            "Continue keeps the source you last watched.",
            prefs.order.label(),
            Order::ALL.map(|order| {
                let next = SourcePrefs {
                    order,
                    ..prefs.clone()
                };
                (order.label().to_string(), Action::Sources(next))
            }),
        );
        let size = |gb| {
            if gb == 0 {
                "Any size".to_string()
            } else {
                format!("{gb} GB")
            }
        };
        let largest = self.picker(
            "Largest file",
            "Sources that don’t list a size still show.",
            &size(prefs.max_gb),
            [2, 5, 10, 20, 40, 80, 0].map(|max_gb| {
                let next = SourcePrefs {
                    max_gb,
                    ..prefs.clone()
                };
                (size(max_gb), Action::Sources(next))
            }),
        );
        let language = self.picker(
            "Source language",
            "Moves sources that name this language up the list. The others still show.",
            prefs.spoken().map_or("Any", Language::label),
            std::iter::once(None)
                .chain(Language::ALL.map(Some))
                .map(|language| {
                    let next = SourcePrefs {
                        language: language.map(|it| it.code().to_owned()),
                        ..prefs.clone()
                    };
                    let label = language.map_or("Any", Language::label);
                    (label.to_string(), Action::Sources(next))
                }),
        );
        let hdr = self.picker(
            "HDR video",
            "Sources that don’t say whether they are HDR still show.",
            prefs.hdr.label(),
            HdrFilter::ALL.map(|hdr| {
                let next = SourcePrefs {
                    hdr,
                    ..prefs.clone()
                };
                (hdr.label().to_string(), Action::Sources(next))
            }),
        );
        let duplicates = self.switch(
            "hide-duplicates",
            "Hide duplicate sources",
            prefs.dedupe,
            Action::Sources(SourcePrefs {
                dedupe: !prefs.dedupe,
                ..prefs.clone()
            }),
        );
        let unready = self.switch(
            "hide-unready",
            "Hide sources that aren’t ready",
            prefs.hide_unready,
            Action::Sources(SourcePrefs {
                hide_unready: !prefs.hide_unready,
                ..prefs.clone()
            }),
        );
        let torrents = self.switch(
            "hide-torrents",
            "Hide torrents",
            prefs.hide_torrents,
            Action::Sources(SourcePrefs {
                hide_torrents: !prefs.hide_torrents,
                ..prefs.clone()
            }),
        );
        div()
            .child(section("Sources"))
            .child(order)
            .child(language)
            .child(largest)
            .child(hdr)
            .child(row(
                view,
                "Hide duplicate sources",
                "When several addons list the same file, only the best copy shows.",
                duplicates,
            ))
            .child(row(
                view,
                "Hide sources that aren’t ready",
                "Your provider still has to download these before they can play.",
                unready,
            ))
            .child(row(
                view,
                "Hide torrents",
                "People sharing a torrent can see your IP address.",
                torrents,
            ))
    }

    /// A friend's own TorBox, for a party film none of their addons lists.
    fn torbox(&mut self, state: &super::super::TorBoxRow) -> Div {
        use super::super::TorBoxAction;
        let view = self.view;
        let detail = state.note.unwrap_or(
            "When none of your addons has the host’s copy, Panorama looks for it on your own \
             TorBox. Your key stays on this computer.",
        );
        let control = if let Some(input) = state.input.as_ref().filter(|_| state.editing) {
            let save = self.pill(
                "torbox-save",
                if state.checking {
                    "Checking…"
                } else {
                    "Save"
                },
                TorBoxAction::Save.into(),
                state.checking,
            );
            let cancel = self.pill(
                "torbox-cancel",
                "Cancel",
                TorBoxAction::Cancel.into(),
                false,
            );
            div()
                .flex()
                .items_center()
                .gap(space::SM)
                .child({
                    let focused =
                        gpui::Focusable::focus_handle(input, self.cx).is_focused(self.window);
                    // design-system: the key is 32 characters; the field fits it at body size.
                    div().w(px(240.)).child(
                        ui::field::frame(focused, false).child(ui::field::input(
                            gpui_component::input::Input::new(input)
                                .content_type(gpui_component::input::InputContentType::Password)
                                .mask_toggle()
                                .aria_label("TorBox API key"),
                        )),
                    )
                })
                .child(save)
                .child(cancel)
        } else if state.saved {
            let remove = self.pill(
                "torbox-remove",
                "Remove",
                TorBoxAction::Remove.into(),
                false,
            );
            div()
                .flex()
                .items_center()
                .gap(space::MD)
                .child(
                    div()
                        .body()
                        .text_color(view.theme.ink_muted)
                        .child("Key saved"),
                )
                .child(remove)
        } else {
            div().child(self.pill("torbox-add", "Add key", TorBoxAction::Add.into(), false))
        };
        row(view, "Your TorBox", detail, control)
    }
    pub(super) fn controls(
        &mut self,
        c: controls::Controls,
        d: Device,
        discord: Option<&prefs::DiscordView>,
        links: &LinksRow,
        updates: UpdatesRow,
    ) -> Div {
        let v = self.view;
        let steps = &[1, 3, 5, 10, 15, 30, 60];
        let mut page = div()
            .child(section("Seeking"))
            .child(self.seconds("Arrow keys", "", c.seek_seconds, steps, |n| {
                Action::Controls(controls::Controls {
                    seek_seconds: n,
                    ..c
                })
            }))
            .child(
                self.seconds("Shift + arrow keys", "", c.shift_seek_seconds, steps, |n| {
                    Action::Controls(controls::Controls {
                        shift_seek_seconds: n,
                        ..c
                    })
                }),
            )
            .child(section("Player"));
        for (title, detail, on, next) in [
            (
                "Show clock",
                "",
                c.show_clock,
                controls::Controls {
                    show_clock: !c.show_clock,
                    ..c
                },
            ),
            (
                "Show statistics while loading",
                "",
                c.loading_stats,
                controls::Controls {
                    loading_stats: !c.loading_stats,
                    ..c
                },
            ),
            (
                "Pause when minimized",
                "Only when watching alone.",
                c.pause_minimized,
                controls::Controls {
                    pause_minimized: !c.pause_minimized,
                    ..c
                },
            ),
            (
                "Escape exits full screen",
                "",
                c.escape_fullscreen,
                controls::Controls {
                    escape_fullscreen: !c.escape_fullscreen,
                    ..c
                },
            ),
        ] {
            page = page.child(row(
                v,
                title,
                detail,
                self.switch(title, title, on, Action::Controls(next)),
            ));
        }
        page = page
            .child(section("Episodes"))
            .child(row(
                v,
                "Skip button",
                "Offers to skip intros, recaps and credits.",
                self.switch(
                    "skip-button",
                    "Skip button",
                    c.skip_button,
                    Action::Controls(controls::Controls {
                        skip_button: !c.skip_button,
                        ..c
                    }),
                ),
            ))
            .child(row(
                v,
                "Autoplay next episode",
                "",
                self.switch(
                    "autoplay",
                    "Autoplay next episode",
                    c.autoplay,
                    Action::Controls(controls::Controls {
                        autoplay: !c.autoplay,
                        ..c
                    }),
                ),
            ))
            .child(self.seconds(
                "Show next episode",
                "Time before the episode ends.",
                c.popup_seconds,
                &[5, 10, 15, 20, 30, 35, 45, 60, 90],
                |n| {
                    Action::Controls(controls::Controls {
                        popup_seconds: n,
                        ..c
                    })
                },
            ))
            .child(section("Desktop"))
            .child(row(
                v,
                "Quit on close",
                "When off, closing the window minimizes Panorama. Use Ctrl+Q or ⌘Q to quit.",
                self.switch(
                    "quit",
                    "Quit on close",
                    d.quit_on_close,
                    Action::Device(Device {
                        quit_on_close: !d.quit_on_close,
                        ..d
                    }),
                ),
            ));
        let saving = self.disabled;
        if let Some(a) = discord {
            self.disabled |= a.busy || !a.available;
            page = page.child(row(
                v,
                "Share activity on Discord",
                a.error.unwrap_or_else(|| a.helper()),
                self.switch(
                    "discord",
                    "Share activity on Discord",
                    a.enabled,
                    Action::Discord,
                ),
            ));
            self.disabled = saving;
        }
        self.disabled |= links.busy;
        page = page.child(row(
            v,
            "Open Stremio and magnet links",
            links.error.clone().unwrap_or_else(|| {
                "Addon install links and torrent links from your browser open in Panorama.".into()
            }),
            self.switch(
                "links",
                "Open Stremio and magnet links",
                links.on,
                Action::OpenLinks,
            ),
        ));
        self.disabled = saving;
        let label = if updates.available {
            "See what's new"
        } else {
            "Check for updates"
        };
        page.child(section("Updates")).child(row(
            v,
            "Panorama",
            updates.detail,
            self.pill("updates", label, Action::Updates, false),
        ))
    }

    fn colors(
        &mut self,
        title: &'static str,
        current: Option<Rgb>,
        change: fn(Option<Rgb>) -> Sub,
        transparent: bool,
    ) -> Div {
        let t = self.view.theme;
        let colors = [
            ("White", Some([255, 255, 255])),
            ("Yellow", Some([255, 230, 80])),
            ("Mint", Some([132, 255, 201])),
            ("Sky", Some([130, 204, 255])),
            ("Black", Some([0, 0, 0])),
            ("Transparent", None),
        ];
        let mut swatches = div().flex().items_center().gap(space::SM);
        for (name, rgb) in colors {
            if rgb.is_none() && !transparent {
                continue;
            }
            let selected = current == rgb;
            let paint = rgb.map(|[r, g, b]| gpui::rgb(u32::from_be_bytes([0, r, g, b])));
            swatches = swatches.child(
                self.click(
                    format!("{title}-{name}"),
                    format!("{title}, {name}"),
                    Action::Subtitle(change(rgb)),
                    false,
                    Hover::Own,
                )
                .choice(selected)
                .w(px(36.))
                .when(selected, |b| b.border_2().border_color(t.ink))
                .when(!selected, |b| {
                    b.hover(|s| s.border_2().border_color(t.input_border))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(24.))
                        .rounded_full()
                        .border_1()
                        .border_color(t.rule)
                        .when_some(paint, |b, p| b.bg(p))
                        .when(rgb.is_none(), |b| b.child("∕")),
                ),
            );
        }
        row(self.view, title, "", swatches)
    }

    pub(super) fn preview(&self, p: &SubtitlePreferences) -> Div {
        let v = self.view;
        let t = v.theme;
        let look = Appearance::from(p);
        let height = (v.height * 0.27).clamp(140., 240.);
        let bottom = bottom_inset(
            height,
            look.font_px * look.line_height + look.padding_y * 2.,
            p.vertical_position as f32,
        );
        div()
            .mt(space::XL)
            .relative()
            .overflow_hidden()
            .h(px(height))
            .w_full()
            .bg(t.surface_strong)
            .child(
                gpui::img("preview.jpg")
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(bottom))
                    .flex()
                    .justify_center()
                    .child(crate::routes::player::styled_cue("See you soon.", &look)),
            )
    }
    /// A choice of subtitle language, `none` first; `taken` is chosen elsewhere.
    fn languages(
        &mut self,
        title: &'static str,
        none: &'static str,
        chosen: Option<Lang>,
        taken: Option<Lang>,
        pick: fn(Option<Lang>) -> Sub,
    ) -> Div {
        let name = |lang: Option<Lang>| lang.map_or(none.into(), |lang| lang.name());
        let choices = std::iter::once(None)
            .chain(Lang::common().filter(|lang| Some(*lang) != taken).map(Some))
            .map(|lang| (name(lang).into_owned(), Action::Subtitle(pick(lang))));
        self.picker(title, "", &name(chosen), choices)
    }
    pub(super) fn subtitles(&mut self, p: &SubtitlePreferences) -> Div {
        let v = self.view;
        let mut page = div().child(section("Appearance"));
        for (field, ids) in [
            (Field::FontSize, ["size-down", "size-up"]),
            (Field::VerticalPosition, ["position-down", "position-up"]),
            (Field::Outline, ["outline-down", "outline-up"]),
        ] {
            page = page.child(row(
                v,
                if field == Field::VerticalPosition {
                    "Vertical position"
                } else {
                    field.label()
                },
                "",
                self.subtitle(p, field, ids),
            ));
        }
        let weights = [
            ("regular", "Regular", FontWeight::Regular),
            ("medium", "Medium", FontWeight::Medium),
            ("bold", "Bold", FontWeight::Bold),
        ]
        .map(|(id, name, w)| {
            (
                id,
                name,
                p.font_weight == w,
                Action::Subtitle(Sub::Weight(w)),
            )
        });
        page = page
            .child(row(
                v,
                "Font weight",
                "",
                self.options("Font weight", weights),
            ))
            .child(self.colors(
                "Text color",
                Some(p.text_color),
                |c| Sub::Text(c.unwrap_or([255; 3])),
                false,
            ))
            .child(self.colors(
                "Outline color",
                Some(p.outline_color),
                |c| Sub::Edge(c.unwrap_or([0; 3])),
                false,
            ))
            .child(self.colors(
                "Background",
                (p.box_opacity > 0.).then_some(p.box_color),
                Sub::Background,
                true,
            ))
            .child(row(
                v,
                "Background opacity",
                "",
                self.subtitle(p, Field::BoxOpacity, ["bg-down", "bg-up"]),
            ))
            .child(row(
                v,
                "Style ASS subtitles",
                "Replace the track’s original layout and effects with your text style.",
                self.switch(
                    "ass",
                    "Style ASS subtitles",
                    p.style_ass,
                    Action::Subtitle(Sub::Ass),
                ),
            ))
            .child(section("Languages"))
            .child(self.languages("Default subtitles", "Off", p.language, None, Sub::Primary));
        if p.language.is_some() {
            page = page
                .child(self.languages(
                    "Fallback language",
                    "None",
                    p.secondary_language,
                    p.language,
                    Sub::Secondary,
                ))
                .child(row(
                    v,
                    "Only show preferred languages",
                    "",
                    self.switch(
                        "preferred",
                        "Only show preferred languages",
                        p.preferred_only,
                        Action::Subtitle(Sub::Filter),
                    ),
                ));
        }
        page
    }
}
