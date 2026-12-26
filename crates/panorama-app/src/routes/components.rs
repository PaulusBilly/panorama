//! Every component in `ui/`, in each of its states, for checking the design system by eye.
//! Open it with `--route components`; it has no sidebar item. Each section shows the states
//! side by side, then a live copy that hovers, focuses and clicks like the real thing.
//! "Worst-case content" swaps in long labels and names to show where each one breaks.
use crate::{
    app::AppShell,
    args::Args,
    button::{Button, Icon},
    home_layout::ViewSettings,
    theme::{Place, Theme, Typography, focus_ring, space},
    ui::{
        self, SettingRow,
        badge::badge,
        choice_row,
        empty_state::EmptyState,
        menu, pill,
        portrait::{Photo, portrait},
        progress, section_header, segmented,
        status::{Tone, dot, status},
        switch,
    },
};
use gpui::{
    Context, Div, Entity, FocusHandle, KeyDownEvent, ScrollHandle, Stateful, Subscription,
    WeakEntity, Window, div, prelude::*, px, svg,
};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{collections::HashMap, time::Duration};

/// How wide a specimen card is, so a row of states scans as columns.
const CARD: f32 = 240.0;
/// Longest name the live field takes before it shows its error.
const FIELD_LIMIT: usize = 24;

pub struct Components {
    shell: WeakEntity<AppShell>,
    id: u64,
    args: Args,
    scroll: ScrollHandle,
    scrolled: bool,
    focus: HashMap<&'static str, FocusHandle>,
    input: Entity<InputState>,
    _input_events: Subscription,
    worst: bool,
    switch_on: bool,
    setting_on: bool,
    segment: usize,
    choice: usize,
    menu_choice: usize,
    clicks: u32,
    busy: bool,
}

impl Components {
    pub fn new(
        shell: WeakEntity<AppShell>,
        args: Args,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name this room"));
        let events = cx.subscribe_in(&input, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            worst: args.worst_case,
            shell,
            id,
            args,
            scroll: ScrollHandle::new(),
            scrolled: false,
            focus: HashMap::new(),
            input,
            _input_events: events,
            switch_on: true,
            setting_on: false,
            segment: 0,
            choice: 1,
            menu_choice: 0,
            clicks: 0,
            busy: false,
        }
    }

    fn view(&self, window: &Window, cx: &Context<Self>) -> ViewSettings {
        let (theme, active, keyboard, reduced) = self
            .shell
            .upgrade()
            .map(|shell| {
                let shell = shell.read(cx);
                (
                    shell.theme,
                    shell.is_current(self.id),
                    shell.keyboard_navigation,
                    shell.reduced_motion,
                )
            })
            .unwrap_or_default();
        ViewSettings {
            width: f32::from(window.viewport_size().width),
            height: f32::from(window.viewport_size().height),
            theme,
            active,
            keyboard,
            reduced,
        }
    }

    fn handle(&mut self, key: &'static str, cx: &mut Context<Self>) -> FocusHandle {
        self.focus
            .entry(key)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// The normal text, or the long one when "Worst-case content" is on.
    fn pick(&self, normal: &'static str, worst: &'static str) -> &'static str {
        if self.worst { worst } else { normal }
    }

    /// A focusable control that runs `act` on click, Enter or Space, with the keyboard ring.
    #[allow(clippy::too_many_arguments)]
    fn pressable(
        &mut self,
        key: &'static str,
        role: gpui::Role,
        radius: f32,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, &mut Context<Self>) + Clone + 'static,
    ) -> Stateful<Div> {
        let focus = self.handle(key, cx);
        let on_key = act.clone();
        let element = div()
            .id(key)
            .role(role)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                act(this, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    on_key(this, cx);
                    cx.notify();
                }
            }));
        focus_ring(
            element,
            &focus,
            view.theme,
            view.active,
            view.keyboard,
            radius,
            window,
        )
    }

    fn buttons(&mut self, view: ViewSettings, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let reduced = view.reduced;
        let label = self.pick("Watch", "Watch with everyone in the room tonight");
        let statics = [
            (
                "Primary",
                Button::primary("b-primary", label).leading(Icon::Play),
            ),
            ("Glass", Button::glass("b-glass", label)),
            ("Danger", Button::danger("b-danger", "End party")),
            (
                "Round",
                Button::round("b-round", Icon::Plus, "Add to watchlist"),
            ),
            ("Compact", Button::glass("b-compact", label).compact()),
            (
                "Disabled",
                Button::primary("b-disabled", label).disabled(true),
            ),
            ("Busy", Button::primary("b-busy", label).busy(true)),
            (
                "Progress",
                Button::primary("b-progress", "1h 28m").progress(0.4),
            ),
        ];
        let mut row = specimens();
        for (state, button) in statics {
            row = row.child(specimen(
                state,
                button.reduced_motion(reduced).tab_stop(false),
            ));
        }
        let play = self.handle("live-play", cx);
        let load = self.handle("live-load", cx);
        let clicks = self.clicks;
        let live = div()
            .flex()
            .items_center()
            .gap(space::SM)
            .child(
                Button::primary("live-play", label)
                    .leading(Icon::Play)
                    .focus(&play, view.keyboard)
                    .reduced_motion(reduced)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.clicks += 1;
                        cx.notify();
                    })),
            )
            .child(
                Button::glass("live-load", "Load for 2 seconds")
                    .focus(&load, view.keyboard)
                    .busy(self.busy)
                    .reduced_motion(reduced)
                    .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
            )
            .child(
                div()
                    .body()
                    .text_color(view.theme.ink_muted)
                    .child(format!("Pressed {clicks} times")),
            );
        section(
            "Button",
            "button.rs",
            "One primary per view. Hover and pressed show on the live copy.",
            row,
            Some(live),
        )
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fields(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let theme = view.theme;
        let value = self.pick(
            "Friday film club",
            "The longest-running Friday night film club",
        );
        let filled = |focused, error| {
            ui::field::frame(focused, error)
                .w(px(CARD))
                .child(div().body().text_color(theme.ink).truncate().child(value))
        };
        let row = specimens()
            .child(specimen(
                "Empty",
                ui::field::frame(false, false).w(px(CARD)).child(
                    div()
                        .body()
                        .text_color(theme.ink_muted)
                        .child("Name this room"),
                ),
            ))
            .child(specimen("Filled", filled(false, false)))
            .child(specimen("Focused", filled(true, false)))
            .child(specimen(
                "Error",
                div().flex().flex_col().child(filled(false, true)).child(
                    ui::field::error("s-field-error", "That room code has expired.").w(px(CARD)),
                ),
            ))
            .child(specimen(
                "Labelled",
                ui::field::labelled("Room name", filled(false, false)),
            ));
        let text = self.input.read(cx).value().to_string();
        let too_long = text.chars().count() > FIELD_LIMIT;
        let focused = gpui::Focusable::focus_handle(&self.input, cx).is_focused(window);
        let live = div()
            .w(px(CARD * 1.5))
            .flex()
            .flex_col()
            .child(ui::field::labelled(
                "Room name",
                ui::field::frame(focused, too_long).child(ui::field::input(
                    Input::new(&self.input).aria_label("Room name"),
                )),
            ))
            .when(too_long, |live| {
                live.child(ui::field::error(
                    "live-field-error",
                    format!("Keep it to {FIELD_LIMIT} characters."),
                ))
            });
        section(
            "Field",
            "ui/field.rs",
            "Type more than 24 characters in the live field to see its error.",
            row,
            Some(live),
        )
    }

    fn switches(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let row = specimens()
            .child(specimen("Off", switch(false)))
            .child(specimen("On", switch(true)));
        let on = self.switch_on;
        let live = self
            .pressable(
                "live-switch",
                gpui::Role::Switch,
                10.0,
                view,
                window,
                cx,
                |this, _| this.switch_on = !this.switch_on,
            )
            .aria_label("Subtitles")
            .aria_toggled(toggled(on))
            .rounded_full()
            .child(switch(on));
        section(
            "Switch",
            "ui/switch.rs",
            "",
            row,
            Some(div().flex().child(live)),
        )
    }

    fn segments(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let labels = if self.worst {
            [
                "Automatic",
                "SDR compatibility",
                "Native HDR with tone mapping",
            ]
        } else {
            ["Automatic", "Compatibility", "Native"]
        };
        let fixed = |selected: usize| {
            labels
                .iter()
                .enumerate()
                .fold(segmented::track(), |track, (index, label)| {
                    track.child(segmented::segment(div(), index == selected).child(*label))
                })
        };
        let row = specimens()
            .child(specimen("First chosen", fixed(0)))
            .child(specimen("Last chosen", fixed(2)));
        let mut live = segmented::track();
        for (index, label) in labels.into_iter().enumerate() {
            let key = ["live-segment-0", "live-segment-1", "live-segment-2"][index];
            let selected = self.segment == index;
            let segment = self
                .pressable(
                    key,
                    gpui::Role::RadioButton,
                    16.0,
                    view,
                    window,
                    cx,
                    move |this, _| this.segment = index,
                )
                .aria_toggled(toggled(selected));
            live = live.child(segmented::segment(segment, selected).child(label));
        }
        section(
            "Segmented",
            "ui/segmented.rs",
            "",
            row,
            Some(div().flex().child(live)),
        )
    }

    fn choices(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let theme = view.theme;
        let title = self.pick(
            "Fixture Torrent 1080p",
            "Aftersun.2022.1080p.BluRay.x265.10bit.DDP5.1.Atmos-FIXTURE",
        );
        let detail = self.pick(
            "4.2 GB · 128 seeders",
            "4.2 GB · 128 seeders · Fixture Streams · English, French, German subtitles",
        );
        let fixed = |selected: bool, enabled: bool| {
            choice_row::frame(div(), selected, enabled)
                .w(px(CARD * 1.4))
                .px(space::MD)
                .when(!enabled, |row| row.opacity(0.4))
                .child(choice_row::text(title, Some(detail)))
                .child(choice_row::check(selected))
        };
        let row = specimens()
            .child(specimen("Rest", fixed(false, true)))
            .child(specimen("Chosen", fixed(true, true)))
            .child(specimen("Unavailable", fixed(false, false)))
            .child(specimen(
                "Title only",
                choice_row::frame(div(), false, true)
                    .w(px(CARD * 1.4))
                    .px(space::MD)
                    .child(choice_row::text(title, None::<&str>))
                    .child(choice_row::check(false)),
            ));
        let mut live = div()
            .w(px(CARD * 1.8))
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(theme.rule);
        for (index, name) in ["720p", "1080p", "2160p HDR"].into_iter().enumerate() {
            let key = ["live-choice-0", "live-choice-1", "live-choice-2"][index];
            let selected = self.choice == index;
            let element = self
                .pressable(
                    key,
                    gpui::Role::RadioButton,
                    0.0,
                    view,
                    window,
                    cx,
                    move |this, _| this.choice = index,
                )
                .aria_toggled(toggled(selected));
            live = live.child(
                choice_row::frame(element, selected, true)
                    .px(space::MD)
                    .child(choice_row::text(name, Some(detail)))
                    .child(choice_row::check(selected)),
            );
        }
        section(
            "Choice row",
            "ui/choice_row.rs",
            "Exclusive choices: a source, a track, a details provider.",
            row,
            Some(live),
        )
    }

    fn setting_rows(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let description = self.pick(
            "Use the GPU when available. Changes apply to the next video.",
            "Use the GPU when available, which saves battery on long films. Changes apply to the \
             next video you open, not to the one playing now.",
        );
        let on = self.setting_on;
        let toggle = self
            .pressable(
                "live-setting",
                gpui::Role::Switch,
                10.0,
                view,
                window,
                cx,
                |this, _| this.setting_on = !this.setting_on,
            )
            .aria_label("Hardware decoding")
            .aria_toggled(toggled(on))
            .rounded_full()
            .child(switch(on));
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::XL)
            .child(specimen(
                "With a description",
                SettingRow::new("Hardware decoding", description, switch(true)),
            ))
            .child(specimen(
                "Title alone",
                SettingRow::new("Audio language", "", switch(false)),
            ))
            .child(specimen(
                "Stacked, for narrow columns",
                SettingRow::new("Hardware decoding", description, switch(true)).stacked(true),
            ));
        let live = div()
            .w_full()
            .child(SettingRow::new("Hardware decoding", description, toggle));
        section("Setting row", "ui/setting_row.rs", "", body, Some(live))
    }

    fn menus(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let items = if self.worst {
            [
                "Popular",
                "Criterion Collection: every spine number, newest first",
                "New this week",
            ]
        } else {
            ["Popular", "Featured", "New this week"]
        };
        let fixed = menu::panel()
            .w(px(CARD))
            .child(menu::group("Fixture Streams"))
            .child(menu::item(div(), items[0], true, false))
            .child(menu::item(div(), items[1], false, true))
            .child(menu::item(div(), items[2], false, false));
        let row = specimens().child(specimen("Chosen, arrow-key row, rest", fixed));
        let mut live = menu::panel().w(px(CARD)).child(menu::group("Catalog"));
        for (index, item) in items.into_iter().enumerate() {
            let key = ["live-menu-0", "live-menu-1", "live-menu-2"][index];
            let selected = self.menu_choice == index;
            let element = self
                .pressable(
                    key,
                    gpui::Role::MenuItemRadio,
                    0.0,
                    view,
                    window,
                    cx,
                    move |this, _| this.menu_choice = index,
                )
                .aria_toggled(toggled(selected));
            live = live.child(menu::item(element, item, selected, false));
        }
        section(
            "Menu",
            "ui/menu.rs",
            "The account and catalog menus.",
            row,
            Some(live),
        )
    }

    /// Explore's filters, the links in a film's credits, and the portraits of who made it.
    fn browsing(&self) -> Div {
        let genre = self.pick("Drama", "Science Fiction & Fantasy for the whole family");
        let name = self.pick(
            "Wim Wenders",
            "Florian Henckel von Donnersmarck the Younger",
        );
        let filters = specimens()
            .child(specimen(
                "Selected",
                pill::pill(div().id("pill-on"), genre, true),
            ))
            .child(specimen(
                "Rest",
                pill::pill(div().id("pill-off"), genre, false),
            ))
            .child(specimen(
                "Chip",
                div()
                    .w(px(CARD))
                    .flex()
                    .child(pill::chip(div().id("chip"), ui::browse_title(name))),
            ))
            .child(specimen(
                "Text link",
                div().body().child(ui::text_link("text-link", name, name)),
            ));
        let size = (CARD * 0.6, CARD * 0.6);
        let title = crate::theme::typography::TITLE;
        let portraits = specimens()
            .child(specimen(
                "No photo",
                portrait(name, Photo::None, size, title),
            ))
            .child(specimen(
                "Loading",
                portrait(name, Photo::Coming, size, title),
            ));
        div()
            .flex()
            .flex_col()
            .child(section(
                "Filters and links",
                "ui/pill.rs, ui/link.rs",
                "One pill of a row is selected. A chip names the filter in force and removes it.",
                filters,
                None,
            ))
            .child(section(
                "Portrait",
                "ui/portrait.rs",
                "Black and white, square on Explore and a person's page.",
                portraits,
                None,
            ))
    }

    fn small_parts(&self, theme: Theme) -> Div {
        let quality = self.pick("HD", "HDR10+ · Dolby Vision · Atmos");
        let badges = specimens()
            .child(specimen("Quality", badge(quality)))
            .child(specimen("4K", badge("4K")))
            .child(specimen("Label", badge("Built in")))
            .child(specimen("Clock", ui::badge::clock()));
        let words = if self.worst {
            [
                "Checking every installed addon",
                "Ready on all four computers",
                "Slow: 2 of 4 people still buffering",
                "Can't reach their stream addon",
            ]
        } else {
            ["Checking", "Ready", "Slow", "Can't play"]
        };
        let statuses = [
            ("Neutral", Tone::Neutral),
            ("Positive", Tone::Positive),
            ("Caution", Tone::Caution),
            ("Danger", Tone::Danger),
        ]
        .into_iter()
        .zip(words)
        .fold(specimens(), |row, ((state, tone), word)| {
            row.child(specimen(state, status(tone, word)))
        })
        .child(specimen("Dot alone", dot(Tone::Positive)));
        let aside = self.pick("3 installed", "3 installed · 1 needs attention · 2 updates");
        let headers = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::XL)
            .child(specimen(
                "Section (its own top margin removed here)",
                section_header::section("Video", Some(aside.into())).mt_0(),
            ))
            .child(specimen(
                "Group",
                section_header::group("People", Some(aside.into())),
            ));
        div()
            .flex()
            .flex_col()
            .child(section("Badge", "ui/badge.rs", "", badges, None))
            .child(section(
                "Status",
                "ui/status.rs",
                "Colour always comes with a word or an icon.",
                statuses,
                None,
            ))
            .child(section(
                "Section header",
                "ui/section_header.rs",
                "",
                headers,
                None,
            ))
            .text_color(theme.ink)
    }

    fn empty_states(&mut self, view: ViewSettings, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let focus = self.handle("empty-retry", cx);
        let message = self.pick(
            "Couldn't load this catalog.",
            "Couldn't load this catalog. The addon that provides it didn't answer within 30 \
             seconds, and the copy saved on this computer is from last week.",
        );
        let body = specimens()
            .child(specimen(
                "With an action",
                div().w(px(CARD * 1.6)).child(
                    EmptyState {
                        message: message.into(),
                        label: "Try again",
                        theme: view.theme,
                        focus: &focus,
                        active: view.active,
                        keyboard: view.keyboard,
                    }
                    .render(|_, _, _| {}),
                ),
            ))
            .child(specimen(
                "Notice alone",
                div().w(px(CARD * 1.6)).child(ui::empty_state::notice(
                    "Panorama can't reach the internet.",
                    view.theme,
                )),
            ));
        section(
            "Empty state",
            "ui/empty_state.rs",
            "What a view shows when it has nothing to list or its data failed.",
            body,
            None,
        )
    }

    fn artwork_parts(&self, theme: Theme) -> Div {
        let card = |fraction: f32| {
            div()
                .relative()
                .w(px(CARD))
                .h(px(CARD * 9.0 / 16.0))
                .bg(theme.artwork_empty)
                .child(progress::card_edge(fraction))
        };
        let progress_row = specimens()
            .child(specimen("Just started", card(0.02)))
            .child(specimen("Halfway", card(0.5)))
            .child(specimen("Finished", card(1.0)))
            .child(specimen(
                "Inline",
                div().w(px(CARD)).child(progress::inline(0.4)),
            ));
        let arrow = |hover: bool| {
            div()
                .size(px(CARD * 0.5))
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.artwork_empty)
                .child(
                    div()
                        .id(if hover { "arrow-live" } else { "arrow-rest" })
                        .size(px(40.0))
                        .map(ui::arrow::frost)
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(hover, |pill| {
                            pill.cursor_pointer().hover(ui::arrow::frost_hover)
                        })
                        .child(
                            svg()
                                .path("chevron-right.svg")
                                .size(px(20.0))
                                .text_color(theme.ink),
                        ),
                )
        };
        let arrows = specimens()
            .child(specimen("Rest", arrow(false)))
            .child(specimen("Live: hover it", arrow(true)));
        let name = self.pick(
            "Perfect Days",
            "The Assassination of Jesse James by the Coward Robert Ford",
        );
        let titles = specimens().child(specimen(
            if self.worst {
                "Stored as \u{201c}The Assassination of Jesse James\u{2026}\u{201d}"
            } else {
                "Stored as \u{201c}Perfect Days\u{201d}"
            },
            div()
                .w(px(CARD * 1.4))
                .title()
                .line_clamp(2)
                .text_color(theme.ink)
                .child(ui::film_title(name)),
        ));
        div()
            .flex()
            .flex_col()
            .child(section(
                "Progress",
                "ui/progress.rs",
                "Information, not an action: never the accent.",
                progress_row,
                None,
            ))
            .child(section(
                "Arrow",
                "ui/arrow.rs",
                "Pages a carousel over artwork.",
                arrows,
                None,
            ))
            .child(section(
                "Film title",
                "ui/film_title.rs",
                "Only film titles are capitals. Stored in natural case.",
                titles,
                None,
            ))
    }
}

fn toggled(on: bool) -> gpui::accesskit::Toggled {
    if on {
        gpui::accesskit::Toggled::True
    } else {
        gpui::accesskit::Toggled::False
    }
}

/// A row of specimens that wraps, tops aligned so the state names line up.
fn specimens() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap_x(space::XL)
        .gap_y(space::LG)
}

/// One state: its name in `caption`, the component under it.
fn specimen(state: &'static str, element: impl IntoElement) -> gpui::Stateful<Div> {
    div()
        .id(state)
        .flex()
        .flex_col()
        .gap(space::SM)
        .child(
            div()
                .caption()
                .text_color(Theme::default().ink_muted)
                .child(state),
        )
        .child(element)
}

/// A component's section: its name and file, a line on when to use it, its states, then a live
/// copy when it has one.
fn section(
    name: &'static str,
    file: &'static str,
    note: &'static str,
    states: Div,
    live: Option<Div>,
) -> gpui::Stateful<Div> {
    let theme = Theme::default();
    div()
        .id(name)
        .flex()
        .flex_col()
        .child(section_header::section(name, Some(file.into())))
        .when(!note.is_empty(), |section| {
            section.child(
                div()
                    .mt(space::XS)
                    .body()
                    .text_color(theme.ink_muted)
                    .child(note),
            )
        })
        .child(div().mt(space::LG).child(states))
        .when_some(live, |section, live| {
            section.child(
                div()
                    .mt(space::XL)
                    .child(specimen("Live: hover, click, tab to it", live)),
            )
        })
}

impl Render for Components {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view(window, cx);
        let theme = view.theme;
        if !self.scrolled && !self.args.scroll.is_empty() {
            self.scrolled = true;
            let top = self.args.scroll.iter().sum::<f32>();
            self.scroll.set_offset(gpui::point(px(0.0), px(-top)));
        }
        let worst = self.worst;
        let toggle = self
            .pressable(
                "worst-case",
                gpui::Role::Switch,
                10.0,
                view,
                window,
                cx,
                |this, _| this.worst = !this.worst,
            )
            .aria_label("Worst-case content")
            .aria_toggled(toggled(worst))
            .rounded_full()
            .child(switch(worst));
        let page = div()
            .in_column(view.column())
            .page_ends()
            .text_color(theme.ink)
            .child(ui::page_header(view.width, "Components"))
            .child(
                div()
                    .mt(space::XS)
                    .body()
                    .text_color(theme.ink_muted)
                    .child(
                        "Every component in src/ui, in each of its states. Specs live in \
                         crates/panorama-app/DESIGN.md.",
                    ),
            )
            .child(div().mt(space::LG).child(SettingRow::new(
                "Worst-case content",
                "Long labels, names and numbers, to see where each component breaks.",
                toggle,
            )))
            .child(self.buttons(view, cx))
            .child(self.fields(view, window, cx))
            .child(self.switches(view, window, cx))
            .child(self.segments(view, window, cx))
            .child(self.choices(view, window, cx))
            .child(self.setting_rows(view, window, cx))
            .child(self.menus(view, window, cx))
            .child(self.empty_states(view, cx))
            .child(self.browsing())
            .child(self.small_parts(theme))
            .child(self.artwork_parts(theme));
        div()
            .id("components-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(crate::theme::keep_focus_in_view(&self.scroll, page))
    }
}
