//! The control at the end of Explore's filters: which catalog and kinds the grid lists, or how
//! the directors are sorted.
use super::*;
use crate::{catalog_switcher::step, filmography::DirectorSort, ui::menu};
use gpui::{KeyDownEvent, Transformation, deferred, svg};

/// The control grows with its label to this much.
const WIDTH: f32 = 360.0;
const MENU: f32 = 260.0;

/// What a row of the menu does.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Pick {
    Catalog(Vec<CatalogRef>),
    Kind(Option<Kind>),
    Sort(DirectorSort),
}

/// One group of rows: its name, then each row's label, whether it is in force, and its pick.
type Group = (&'static str, Vec<(String, bool, Pick)>);

/// The panel child holding row `active`: every group up to its own puts a name above its rows.
fn child_of(groups: &[usize], active: usize) -> usize {
    let mut end = 0;
    let names = groups
        .iter()
        .position(|rows| {
            end += rows;
            active < end
        })
        .map_or(groups.len(), |group| group + 1);
    active + names
}

fn sort_label(sort: DirectorSort) -> &'static str {
    match sort {
        DirectorSort::Titles => "Most popular",
        DirectorSort::Name => "A–Z",
    }
}

impl Explore {
    fn menu_groups(&self) -> Vec<Group> {
        if self.tab == ExploreTab::Directors {
            let rows = [DirectorSort::Titles, DirectorSort::Name]
                .map(|sort| (sort_label(sort).into(), self.sort == sort, Pick::Sort(sort)));
            return vec![("Sort by", rows.into())];
        }
        let choices = browse::choices(&self.genres);
        let selected_index = self.in_force(&choices);
        let catalogs = choices
            .into_iter()
            .enumerate()
            .map(|(index, choice)| {
                let selected = Some(index) == selected_index;
                (choice.label, selected, Pick::Catalog(choice.catalogs))
            })
            .collect::<Vec<_>>();
        let kinds = [
            ("All", None),
            ("Films", Some(Kind::Movie)),
            ("Series", Some(Kind::Series)),
        ]
        .map(|(label, kind)| (label.into(), self.filter.kind == kind, Pick::Kind(kind)));
        [("Catalog", catalogs), ("Show", kinds.into())]
            .into_iter()
            .filter(|(_, rows)| !rows.is_empty())
            .collect()
    }

    fn pick(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        self.menu.set_open(false);
        self.menu.trigger.focus(window, cx);
        match pick {
            Pick::Catalog(catalogs) => {
                let choices = browse::choices(&self.genres);
                if let Some(at) = browse::position(&choices, &catalogs) {
                    self.filter = browse::fitting(&self.genres, &choices[at], &self.filter);
                }
                self.catalog = catalogs;
                self.retitle(cx);
                self.load(cx);
            }
            Pick::Kind(kind) => {
                self.filter.kind = kind;
                self.retitle(cx);
                self.load(cx);
            }
            Pick::Sort(sort) => {
                self.sort = sort;
                self.list_directors(cx);
            }
        }
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    /// Scrolls the menu to the row the arrow keys are on.
    fn show_active_row(&self) {
        let groups = self
            .menu_groups()
            .iter()
            .map(|(_, rows)| rows.len())
            .collect::<Vec<_>>();
        self.menu_scroll
            .scroll_to_item(child_of(&groups, self.menu.active));
    }

    fn toggle_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu.toggle();
        if self.menu.open {
            self.menu.active = self
                .menu_groups()
                .iter()
                .flat_map(|(_, rows)| rows)
                .position(|(_, selected, _)| *selected)
                .unwrap_or(0);
            self.show_active_row();
            self.menu.menu.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn control(
        &self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let label = if self.tab == ExploreTab::Directors {
            sort_label(self.sort).to_owned()
        } else {
            let mut choices = browse::choices(&self.genres);
            let catalog = self
                .in_force(&choices)
                .map(|at| choices.swap_remove(at).label);
            let kind = self.filter.kind.map(|kind| match kind {
                Kind::Series => "Series".to_owned(),
                _ => "Films".to_owned(),
            });
            match [kind, catalog].into_iter().flatten().collect::<Vec<_>>() {
                parts if parts.is_empty() => "All".into(),
                parts => parts.join(" · "),
            }
        };
        let progress = self.menu.presence.value(Instant::now(), view.reduced);
        let trigger = focus_ring(
            div()
                .id("explore-control")
                .role(gpui::Role::Button)
                .aria_label(match self.tab {
                    ExploreTab::Directors => format!("Sort by: {label}"),
                    ExploreTab::FilmsAndSeries => format!("Catalog: {label}"),
                })
                .aria_expanded(self.menu.open)
                .max_w_full()
                .h(px(CONTROLS))
                .flex()
                .items_center()
                .gap(space::XS)
                .cursor_pointer()
                .label()
                .text_color(theme.ink)
                .on_click(cx.listener(|explore, _, window, cx| explore.toggle_menu(window, cx)))
                .child(div().min_w_0().truncate().child(label))
                .child(
                    svg()
                        .path("chevron-down-thin.svg")
                        .flex_none()
                        .size(px(16.0))
                        .text_color(theme.ink)
                        .when(!view.reduced, |icon| {
                            icon.with_transformation(Transformation::rotate(gpui::radians(
                                std::f32::consts::PI * progress,
                            )))
                        }),
                ),
            &self.menu.trigger,
            theme,
            view.active,
            view.keyboard,
            0.0,
            window,
        );
        div()
            .relative()
            .flex_none()
            .max_w(px(WIDTH))
            .flex()
            .justify_end()
            .child(trigger)
            .when(self.menu.visible(view.reduced), |slot| {
                slot.child(deferred(self.menu_panel(progress, view, cx)).with_priority(1))
            })
    }

    fn menu_panel(
        &self,
        progress: f32,
        view: ViewSettings,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let rise = if view.reduced {
            0.0
        } else {
            -6.0 * (1.0 - progress)
        };
        let mut panel = menu::panel()
            .id("explore-menu")
            .role(gpui::Role::Menu)
            .aria_label("Explore options")
            .absolute()
            .top(px(CONTROLS + 4.0 + rise))
            .right_0()
            .w(px(MENU))
            .max_h(px(420.0))
            .overflow_y_scroll()
            .track_scroll(&self.menu_scroll)
            .opacity(progress)
            .track_focus(&self.menu.menu)
            .on_mouse_down_out(cx.listener(|explore, _, _, cx| {
                explore.menu.set_open(false);
                cx.notify();
            }))
            .on_key_down(cx.listener(|explore, event: &KeyDownEvent, window, cx| {
                let rows = explore
                    .menu_groups()
                    .into_iter()
                    .flat_map(|(_, rows)| rows)
                    .collect::<Vec<_>>();
                let active = explore.menu.active;
                match event.keystroke.key.as_str() {
                    "escape" => {
                        explore.menu.set_open(false);
                        explore.menu.trigger.focus(window, cx);
                    }
                    "up" | "down" => {
                        let delta = if event.keystroke.key == "up" { -1 } else { 1 };
                        explore.menu.active = step(rows.len(), active, delta);
                        explore.show_active_row();
                    }
                    "enter" | "space" => {
                        if let Some((_, _, pick)) = rows.get(active).cloned() {
                            explore.pick(pick, window, cx);
                        }
                    }
                    _ => return,
                }
                cx.notify();
                cx.stop_propagation();
            }));
        let mut index = 0;
        for (name, rows) in self.menu_groups() {
            panel = panel.child(menu::group(name));
            for (label, selected, pick) in rows {
                let row = div()
                    .id(("explore-option", index))
                    .role(gpui::Role::MenuItem)
                    .aria_label(label.clone());
                let active = self.menu.active == index;
                panel = panel.child(menu::item(row, label, selected, active).on_click(
                    cx.listener(move |explore, _, window, cx| {
                        explore.pick(pick.clone(), window, cx)
                    }),
                ));
                index += 1;
            }
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::child_of;

    #[test]
    fn a_rows_child_counts_the_group_names_above_it() {
        assert_eq!(child_of(&[20, 3], 0), 1);
        assert_eq!(child_of(&[20, 3], 19), 20);
        assert_eq!(child_of(&[20, 3], 20), 22);
        assert_eq!(child_of(&[3], 2), 3);
    }
}
