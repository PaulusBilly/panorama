//! "Installed": rows in account order with move, configure and remove controls.
use super::{
    Addons, Slot,
    actions::ROW_STRIDE,
    model::{InstalledRow, RowPending, Screen, error_copy},
    widgets::{View, logo, panel, section_title, spinner, tnum},
};
use crate::a11y::Spoken;
use crate::theme::space;
use crate::ui;
use crate::{
    a11y,
    button::{Button, Icon},
    theme::{Typography, focus_ring},
    ui::empty_state::EmptyState,
};
use gpui::{Context, Div, KeyDownEvent, Window, div, prelude::*, px};
use panorama_core::addons::Health;
use std::time::Instant;

impl Addons {
    pub(super) fn installed_section(
        &mut self,
        current: Screen,
        view: View,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let count = self.rows.len().saturating_sub(self.leaving.len());
        let ready = current == Screen::Ready;
        let mut header = div()
            .flex()
            .items_center()
            .gap(space::SM)
            .child(section_title(theme, "Installed"));
        if ready {
            header = header
                .child(
                    div()
                        .body()
                        .font_features(tnum())
                        .text_color(theme.ink_muted)
                        .child(count.to_string()),
                )
                .child(div().flex_1());
            if count > 0 {
                let checking = self.state.read(cx).checking_addons();
                let check = self.handle(Slot::Check, cx);
                header = header.child(
                    Button::glass(
                        "check-addons",
                        if checking { "Checking" } else { "Check status" },
                    )
                    .leading(Icon::Retry)
                    .compact()
                    .busy(checking)
                    .reduced_motion(view.reduced)
                    .focus(&check, view.keyboard)
                    .tab_stop(view.active)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |state, cx| {
                            if !state.checking_addons() {
                                state.check_addons(std::time::Duration::ZERO, cx);
                                cx.notify();
                            }
                        });
                    })),
                );
            }
            // One addon may be left while reordering, removed on another computer.
            if count > 1 || self.reordering {
                let focus = self.handle(Slot::Reorder, cx);
                let toggle = if self.reordering {
                    Button::primary("reorder", "Done")
                } else {
                    Button::glass("reorder", "Reorder")
                };
                header = header.child(
                    toggle
                        .compact()
                        .focus(&focus, view.keyboard)
                        .tab_stop(view.active)
                        .disabled(
                            self.busy_rows()
                                || self
                                    .rows
                                    .iter()
                                    .any(|row| row.pending == RowPending::ConfirmRemove),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.reordering = !this.reordering;
                            cx.notify();
                        })),
                );
            }
        }
        let section = div()
            .mt(space::XXL)
            .child(header)
            .when(self.reordering, |section| {
                section.child(div().mt(space::SM).body().text_color(theme.ink_muted).child(
                    "Move addons up or down to set their priority. Changes save automatically.",
                ))
            });
        match current {
            Screen::Loading => section.child(skeletons(view)),
            Screen::Failed => {
                let focus = self.handle(Slot::Retry, cx);
                section.child(
                    EmptyState {
                        message: "Couldn't load your addons. Check your connection and try again."
                            .into(),
                        label: "Try again",
                        theme,
                        focus: &focus,
                        active: view.active,
                        keyboard: view.keyboard,
                    }
                    .render(cx.listener(|this, _, _, cx| this.reload(cx))),
                )
            }
            Screen::Ready if count == 0 && self.leaving.is_empty() => section.child(
                panel(theme)
                    .py(space::LG)
                    .body()
                    .text_color(theme.ink_muted)
                    .child("No addons installed. Paste a link above to preview your first addon."),
            ),
            _ => {
                let now = Instant::now();
                let rows = self.rows.clone();
                let last = rows.len().saturating_sub(1);
                let mut list = panel(theme)
                    .id("addon-list")
                    .role(gpui::Role::List)
                    .aria_label("Installed addons")
                    .when(self.reordering, |list| {
                        list.on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                this.reordering = false;
                                this.handle(Slot::Reorder, cx).focus(window, cx);
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                    });
                for (index, row) in rows.iter().enumerate() {
                    list = list.child(self.render_row(index, last, row, now, view, window, cx));
                }
                let state = self.state.read(cx);
                let results = rows
                    .iter()
                    .filter(|row| !self.leaving.contains(&row.key))
                    .filter_map(|row| state.account.addon_health.get(&row.key).copied());
                let (summary, help) = status_summary(results, state.checking_addons());
                section
                    .child(list)
                    .child(a11y::status("addon-health-summary", summary))
                    .when_some(help, |section, text| {
                        section.child(
                            div()
                                .mt(space::MD)
                                .body()
                                .text_color(theme.ink_muted)
                                .child(text),
                        )
                    })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &mut self,
        index: usize,
        last: usize,
        row: &InstalledRow,
        now: Instant,
        view: View,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let theme = view.theme;
        let present = self
            .present
            .get(&row.key)
            .map_or(1.0, |t| t.value(now, view.reduced));
        let slide = self
            .slide
            .get(&row.key)
            .map_or(0.0, |t| t.value(now, view.reduced));
        let leaving = self.leaving.contains(&row.key);
        let image = self.logo_image(row.logo.as_ref(), 40.0, view, window, cx);
        let capabilities = row
            .capabilities
            .iter()
            .map(|capability| capability.label())
            .collect::<Vec<_>>()
            .join("  ·  ");
        let mut column = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(space::SM)
                    .child(
                        div()
                            .id(("addon-name", index))
                            .titled(row.name.clone(), 3)
                            .heading()
                            .text_color(theme.ink)
                            .min_w_0()
                            .truncate()
                            .child(row.name.clone()),
                    )
                    .child(
                        div()
                            .id(("addon-version", index))
                            .spoken(row.version.clone())
                            .label()
                            .flex_shrink_0()
                            .font_features(tnum())
                            .text_color(theme.ink_muted)
                            .child(row.version.clone()),
                    ),
            )
            .child(
                div()
                    .id(("addon-offers", index))
                    .spoken(capabilities.clone())
                    .mt(space::XS)
                    .body()
                    .text_color(theme.ink.opacity(0.76))
                    .truncate()
                    .child(capabilities),
            );
        let state = self.state.read(cx);
        let health = state.account.addon_health.get(&row.key).copied();
        let (text, trouble) = health.map(health_line).unwrap_or_else(|| {
            if state.checking_addons() {
                ("Checking", false)
            } else {
                ("Not checked", false)
            }
        });
        let tone = if trouble {
            ui::status::Tone::Danger
        } else if health.is_some() {
            ui::status::Tone::Positive
        } else {
            ui::status::Tone::Neutral
        };
        let status = ui::status::status(tone, text)
            .id(("row-health", index))
            .spoken(text)
            .flex_none()
            .w(px(132.));
        if let RowPending::Error(error) = row.pending {
            column = column.child(
                div()
                    .id(("row-error", index))
                    .mt(space::XS)
                    .label()
                    .text_color(theme.danger)
                    .alerted(error_copy(&error))
                    .child(error_copy(&error)),
            );
        }
        let controls = self.controls(index, last, row, view, window, cx);
        div()
            .id(("addon-row", index))
            .role(gpui::Role::ListItem)
            .relative()
            .top(px(slide))
            .opacity(present)
            .when(leaving, |outer| {
                outer.h(px(ROW_STRIDE * present)).overflow_hidden()
            })
            .child(
                div()
                    .min_h(px(ROW_STRIDE))
                    .py(space::LG)
                    .when(index != last, |row| {
                        row.border_b_1().border_color(theme.rule)
                    })
                    .flex()
                    .items_center()
                    .gap(space::LG)
                    .child(logo(40.0, &row.name, image, false, theme))
                    .child(column)
                    .when(!matches!(row.pending, RowPending::ConfirmRemove), |r| {
                        r.child(status)
                    })
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .justify_end()
                            .min_w(px(204.))
                            .child(controls),
                    ),
            )
    }

    fn controls(
        &mut self,
        index: usize,
        last: usize,
        row: &InstalledRow,
        view: View,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let key = row.key.clone();
        let name = row.name.clone();
        let strip = div().flex().items_center().gap(space::SM).flex_shrink_0();
        match row.pending {
            RowPending::ConfirmRemove => {
                let confirm = self.handle(Slot::ConfirmRemove(key.clone()), cx);
                let keep = self.handle(Slot::Keep(key.clone()), cx);
                let (remove_key, keep_key, escape_key) = (key.clone(), key.clone(), key.clone());
                strip
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            this.keep(&escape_key, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        div()
                            .label()
                            .text_color(theme.ink)
                            .max_w(px(220.0))
                            .truncate()
                            .child(format!("Remove {name}?")),
                    )
                    .child(
                        Button::danger(("addon-confirm", index), "Remove")
                            .compact()
                            .aria_label(format!("Remove {name}"))
                            .focus(&confirm, view.keyboard)
                            .tab_stop(view.active)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove(remove_key.clone(), cx)
                            })),
                    )
                    .child(
                        Button::glass(("addon-keep", index), "Keep")
                            .aria_label(format!("Keep {name}"))
                            .compact()
                            .focus(&keep, view.keyboard)
                            .tab_stop(view.active)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.keep(&keep_key, window, cx)
                            })),
                    )
            }
            RowPending::Removing => strip
                .child(spinner(14.0, theme.ink_muted, view))
                .child(div().label().text_color(theme.ink_muted).child("Removing")),
            _ => {
                if self.reordering {
                    let up = self.handle(Slot::Up(key.clone()), cx);
                    let down = self.handle(Slot::Down(key.clone()), cx);
                    let (up_key, down_key) = (key.clone(), key.clone());
                    let idle = !self.busy_rows();
                    return strip
                        .child(
                            Button::round(
                                ("addon-up", index),
                                Icon::ArrowUp,
                                format!("Move {name} up"),
                            )
                            .compact()
                            .disabled(!(index > 0 && idle))
                            .focus(&up, view.keyboard)
                            .tab_stop(view.active)
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.move_by(up_key.clone(), -1, cx),
                            )),
                        )
                        .child(
                            Button::round(
                                ("addon-down", index),
                                Icon::ArrowDown,
                                format!("Move {name} down"),
                            )
                            .compact()
                            .disabled(!(index < last && idle))
                            .focus(&down, view.keyboard)
                            .tab_stop(view.active)
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.move_by(down_key.clone(), 1, cx),
                            )),
                        );
                }
                let mut strip = strip;
                if row.configurable {
                    let focus = self.handle(Slot::Configure(key.clone()), cx);
                    let configure_key = key.clone();
                    strip = strip.child(
                        Button::glass(("addon-configure", index), "Configure")
                            .aria_label(format!("Configure {name}"))
                            .compact()
                            .focus(&focus, view.keyboard)
                            .tab_stop(view.active)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.configure(configure_key.clone(), cx)
                            })),
                    );
                }
                if row.protected {
                    strip.child(ui::badge::badge("Built in"))
                } else {
                    let focus = self.handle(Slot::Remove(key.clone()), cx);
                    let remove = div()
                        .id(("addon-remove", index))
                        .role(gpui::Role::Button)
                        .aria_label(format!("Remove {name}"))
                        .cursor_pointer()
                        .h(px(32.))
                        .px(space::MD)
                        .rounded_full()
                        .flex()
                        .items_center()
                        .label()
                        .text_color(theme.ink_muted)
                        .hover(|s| s.bg(theme.danger.opacity(0.14)).text_color(theme.danger))
                        .active(|s| s.bg(theme.danger.opacity(0.24)))
                        .child("Remove")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.ask_remove(&key, window, cx)
                        }));
                    strip.child(focus_ring(
                        remove,
                        &focus,
                        theme,
                        view.active,
                        view.keyboard,
                        16.,
                        window,
                    ))
                }
            }
        }
    }

    pub(super) fn ask_remove(
        &mut self,
        key: &panorama_core::addons::AddonKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_pending(key, RowPending::ConfirmRemove, cx);
        self.handle(Slot::Keep(key.clone()), cx).focus(window, cx);
    }

    pub(super) fn keep(
        &mut self,
        key: &panorama_core::addons::AddonKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_pending(key, RowPending::None, cx);
        self.handle(Slot::Remove(key.clone()), cx).focus(window, cx);
    }
}

fn status_summary(
    results: impl Iterator<Item = Health>,
    checking: bool,
) -> (String, Option<&'static str>) {
    if checking {
        return ("Checking addon connections.".into(), None);
    }
    let mut total = 0;
    let mut reachable = 0;
    let mut unreachable = false;
    for health in results {
        total += 1;
        reachable += usize::from(health == Health::Reachable);
        unreachable |= health == Health::Unreachable;
    }
    if total == 0 {
        return ("No connection results yet.".into(), None);
    }
    let help = if unreachable {
        Some("If an addon stays unreachable, try another network and check its status again.")
    } else if reachable < total {
        Some("An addon server is having trouble. Check again in a few minutes.")
    } else {
        None
    };
    (format!("{reachable} of {total} addons reachable."), help)
}

/// What the last check found for an addon's server, and whether that's a problem.
pub(super) fn health_line(health: Health) -> (&'static str, bool) {
    match health {
        Health::Reachable => ("Reachable", false),
        Health::Unreachable => ("Unreachable", true),
        Health::Slow => ("Timed out (20s)", true),
        Health::Failing => ("Server error", true),
    }
}

fn skeletons(view: View) -> gpui::Stateful<Div> {
    let theme = view.theme;
    let bar = |width: f32, height: f32| div().w(px(width)).h(px(height)).bg(theme.surface_strong);
    let mut list = panel(theme)
        .id("addon-skeleton")
        .announced("Loading your addons");
    for index in 0..3 {
        list = list.child(
            div()
                .min_h(px(ROW_STRIDE))
                .py(space::LG)
                .when(index != 2, |row| row.border_b_1().border_color(theme.rule))
                .flex()
                .items_center()
                .gap(space::LG)
                .child(bar(40.0, 40.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(space::SM)
                        .child(bar(180.0, 16.0))
                        .child(bar(260.0, 10.0)),
                ),
        );
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_announce_only_completed_results_and_offer_one_next_step() {
        let results = [Health::Reachable, Health::Slow, Health::Unreachable];
        assert_eq!(status_summary(results.into_iter(), true).1, None);
        let (summary, help) = status_summary(results.into_iter(), false);
        assert_eq!(summary, "1 of 3 addons reachable.");
        assert!(help.unwrap().contains("network"));
        assert!(
            status_summary([Health::Reachable].into_iter(), false)
                .1
                .is_none()
        );
        assert!(
            status_summary([Health::Failing].into_iter(), false)
                .1
                .is_some()
        );
    }

    #[test]
    fn only_a_server_that_fails_reads_as_a_problem() {
        assert_eq!(health_line(Health::Reachable), ("Reachable", false));
        for health in [Health::Unreachable, Health::Slow, Health::Failing] {
            assert!(health_line(health).1);
        }
    }
}
