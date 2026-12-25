//! The Sources sheet's Order menu: the order each addon's own sources are in. It lives here
//! rather than in Settings because only here is it known which addons have sources.
use super::{
    SourceSheet,
    rows::{Addon, addons},
};
use crate::{
    app_state::AppState, button::Button, playback::source_prefs::Order, theme::motion::*,
    transition::Tween, ui::menu,
};
use gpui::{
    AnyElement, Context, FocusHandle, KeyDownEvent, ScrollHandle, Window, deferred, div,
    prelude::*, px,
};
use panorama_core::addons::StreamGroup;
use std::time::Instant;

const WIDTH: f32 = 260.0;
/// Two addons' orders show whole; more scroll.
const MAX_HEIGHT: f32 = 468.0;

pub(super) struct OrderMenu {
    focus: FocusHandle,
    scroll: ScrollHandle,
    presence: Tween,
    /// The row the arrow keys are on.
    active: Option<Target>,
}

/// A row of the menu by what it does, the addon's manifest id and an order: a late addon moves
/// the rows below it.
type Target = (String, Order);

fn target((addon, order): &(Addon, Order)) -> Target {
    (addon.id.clone(), *order)
}

/// Where `wanted` is now, counting every addon's rows.
fn row_of(orders: &[(Addon, Order)], wanted: &Target) -> Option<usize> {
    (orders.iter()).position(|(addon, order)| addon.id == wanted.0 && *order == wanted.1)
}

impl SourceSheet {
    /// Whether any addon has sources to put in order.
    pub(super) fn can_order(&self) -> bool {
        !self.rows.is_empty() && !addons(&self.listed.groups).is_empty()
    }

    /// Every row of the menu: an addon and an order it could have.
    fn orders(&self) -> Vec<(Addon, Order)> {
        addons(&self.listed.groups)
            .into_iter()
            .flat_map(|addon| Order::ALL.map(|order| (addon.clone(), order)))
            .collect()
    }

    fn open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut presence = Tween::fixed(0.0);
        presence.retarget(1.0, DURATION_FAST, Some(EASE_ENTER), Instant::now());
        let current = |(addon, order): &(Addon, Order)| addon.order(&self.listed) == *order;
        let orders = self.orders();
        let active = orders.iter().find(|row| current(row)).or(orders.first());
        let menu = OrderMenu {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            presence,
            active: active.map(target),
        };
        menu.focus.focus(window, cx);
        self.menu = Some(menu);
        cx.notify();
    }

    /// Puts the menu away and gives its button the focus. Returns whether it was open.
    pub(super) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.menu.take().is_none() {
            return false;
        }
        self.order.focus(window, cx);
        cx.notify();
        true
    }

    fn choose(&mut self, wanted: &Target, window: &mut Window, cx: &mut Context<Self>) {
        let mut orders = self.orders();
        self.close_menu(window, cx);
        let Some(at) = row_of(&orders, wanted) else {
            return;
        };
        let (addon, order) = orders.swap_remove(at);
        let (Some(group), Some(shell)) = (
            self.listed.groups.get(addon.group).cloned(),
            self.shell.upgrade(),
        ) else {
            return;
        };
        let state = shell.read(cx).state.clone();
        // The film page hears of it and picks again, and this sheet follows the page.
        state.update(cx, |state, cx| state.order_sources(&group, order, cx));
    }

    fn step_menu(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let orders = self.orders();
        let last = orders.len().saturating_sub(1);
        let Some(menu) = &mut self.menu else {
            return;
        };
        let on = (menu.active.as_ref()).and_then(|active| row_of(&orders, active));
        let active = match key {
            "up" => on.map_or(0, |on| on.saturating_sub(1)),
            "down" => on.map_or(0, |on| (on + 1).min(last)),
            "home" => 0,
            "end" => last,
            "enter" | "space" => {
                let active = menu.active.clone();
                cx.stop_propagation();
                if let Some(active) = active {
                    self.choose(&active, window, cx);
                }
                return;
            }
            _ => return,
        };
        menu.active = orders.get(active).map(target);
        // Each addon's name is a child of the menu too.
        let child = active + active / Order::ALL.len() + 1;
        let first = active % Order::ALL.len() == 0;
        menu.scroll.scroll_to_item(child - usize::from(first));
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn order_button(
        &self,
        keyboard: bool,
        reduced: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = Button::glass("sources-order", "Order")
            .aria_label("Order of each addon’s sources")
            .compact()
            .focus(&self.order, keyboard)
            .on_click(cx.listener(|sheet, _, window, cx| {
                if !sheet.close_menu(window, cx) {
                    sheet.open_menu(window, cx);
                }
            }));
        let wrap = div().relative().flex_none().child(button);
        let Some(menu) = &self.menu else {
            return wrap.into_any_element();
        };
        let now = Instant::now();
        let progress = menu.presence.value(now, reduced);
        if menu.presence.moving(now, reduced) {
            window.request_animation_frame();
        }
        let rise = if reduced { 0.0 } else { 6.0 * (1.0 - progress) };
        let mut panel = menu::panel()
            .id("sources-orders")
            .role(gpui::Role::Menu)
            .aria_label("Order of each addon’s sources")
            .absolute()
            .top(px(crate::button::Size::Compact.height() + 8.0 - rise))
            .right_0()
            .w(px(WIDTH))
            .max_h(px(MAX_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .opacity(progress)
            .track_focus(&menu.focus)
            .on_key_down(cx.listener(|sheet, event: &KeyDownEvent, window, cx| {
                sheet.step_menu(&event.keystroke.key, window, cx)
            }));
        for (index, choice) in self.orders().into_iter().enumerate() {
            let wanted = target(&choice);
            let (addon, order) = choice;
            if index % Order::ALL.len() == 0 {
                panel = panel.child(menu::group(addon.name.clone()).flex_none());
            }
            let row = div()
                .id(("sources-order", index))
                .flex_none()
                .role(gpui::Role::MenuItemRadio)
                .aria_label(format!("{}, {}", order.label(), addon.name));
            let selected = addon.order(&self.listed) == order;
            let active = keyboard && menu.active.as_ref() == Some(&wanted);
            panel = panel.child(menu::item(row, order.label(), selected, active).on_click(
                cx.listener(move |sheet, _, window, cx| {
                    sheet.choose(&wanted, window, cx);
                }),
            ));
        }
        wrap.child(deferred(panel).with_priority(1))
            .into_any_element()
    }
}

impl AppState {
    /// Puts one addon's sources in `order`, now and from the next start on.
    pub(crate) fn order_sources(
        &mut self,
        group: &StreamGroup,
        order: Order,
        cx: &mut Context<Self>,
    ) {
        self.sources.prefs.set_order(group, order);
        self.save_orders(cx);
        cx.notify();
    }

    /// Writes the addons' orders into the saved settings, off this thread. One write runs at a
    /// time, so an older choice never lands on a newer one.
    fn save_orders(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        if self.sources.saving_orders || services.store.is_none() {
            return;
        }
        self.sources.saving_orders = true;
        let addons = self.sources.prefs.addons.clone();
        let saved = addons.clone();
        let job = services.runtime.clone().spawn_blocking(move || {
            services.update_settings(move |next| next.sources.addons = addons)
        });
        cx.spawn(async move |state, cx| {
            let outcome = job.await;
            let _ = state.update(cx, |state, cx| {
                state.sources.saving_orders = false;
                match outcome {
                    Ok(Ok(_)) => {
                        if state.sources.prefs.addons != saved {
                            state.save_orders(cx);
                        }
                    }
                    Ok(Err(previous)) => {
                        crate::debug::log("Could not save addon source order.".into());
                        if state.sources.prefs.addons == saved {
                            state.sources.prefs.addons = previous.sources.addons;
                            cx.notify();
                        } else {
                            state.save_orders(cx);
                        }
                    }
                    Err(error) => {
                        crate::debug::log(format!("Addon order save task failed: {error}"));
                        if state.sources.prefs.addons != saved {
                            state.save_orders(cx);
                        }
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_addon_above_leaves_the_keys_on_the_same_addons_order() {
        let addon = |id: &str| Addon {
            id: id.into(),
            group: 0,
            name: id.into(),
        };
        let menu = |ids: &[&str]| -> Vec<_> {
            ids.iter()
                .flat_map(|id| Order::ALL.map(|order| (addon(id), order)))
                .collect()
        };
        let before = menu(&["comet"]);
        let on = target(&before[3]);
        assert_eq!(row_of(&before, &on), Some(3));
        let after = menu(&["aiostreams", "comet"]);
        let at = row_of(&after, &on).expect("still listed");
        assert_eq!(at, 3 + Order::ALL.len());
        assert_eq!(target(&after[at]), ("comet".into(), Order::Smallest));
        // An addon that has gone gives its row to nobody.
        assert_eq!(row_of(&menu(&["aiostreams"]), &on), None);
    }
}
