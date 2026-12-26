//! Search's two tabs, and the cast and crew under the second.
use super::*;
use crate::{
    theme::{focus_ring, typography::TITLE},
    ui::{
        browse_title,
        portrait::{self, Photo, portrait},
    },
};
use gpui::{Div, Stateful};
use panorama_core::tmdb::{FoundPeople, FoundPerson};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Films,
    People,
}

/// How the search for people is going.
#[derive(Debug, Default)]
pub(super) enum Found {
    #[default]
    Waiting,
    People(FoundPeople),
    Failed,
}

impl Found {
    pub fn waiting(&self) -> bool {
        matches!(self, Self::Waiting)
    }

    /// The count on the tab: `None` until it is known. TMDB answers a page at a time, so a
    /// longer list says it goes on.
    fn count(&self) -> Option<String> {
        let Self::People(found) = self else {
            return None;
        };
        let more = if found.more { "+" } else { "" };
        Some(format!("{}{more}", found.people.len()))
    }

    pub fn spoken(&self) -> String {
        match self {
            Self::Waiting => "Searching".into(),
            Self::People(found) if found.people.len() == 1 => "1 person".into(),
            // Nobody, or a failure, is said by the message on the page.
            Self::People(found) if found.people.is_empty() => String::new(),
            Self::Failed => String::new(),
            Self::People(found) => format!("{} people", found.people.len()),
        }
    }
}

/// The tab to show once the films are in: with none of them, the people there are instead.
fn settled(tab: Tab, picked: bool, films: bool, people: &Found) -> Tab {
    let anyone = matches!(people, Found::People(found) if !found.people.is_empty());
    if tab == Tab::Films && !picked && !films && anyone {
        Tab::People
    } else {
        tab
    }
}

impl Search {
    pub(super) fn load_people(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.state.read(cx).services.clone() else {
            return;
        };
        self.people = Found::Waiting;
        let mut job = services.people(self.query.clone());
        self.people_task = Some(cx.spawn(async move |search, cx| {
            let found = (&mut job.0).await.ok().flatten();
            let _ = search.update(cx, |search, cx| {
                search.people = found.map_or(Found::Failed, Found::People);
                search.settle_tab();
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn settle_tab(&mut self) {
        let films = self.loading
            || self.error.is_some()
            || self.arrived.as_ref().is_some_and(|films| !films.is_empty())
            || !self.grid.films.is_empty();
        self.tab = settled(self.tab, self.picked, films, &self.people);
    }

    fn pick_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.picked = true;
        if self.tab != tab {
            self.tab = tab;
            self.scroll.set_offset(point(px(0.0), px(0.0)));
        }
        cx.notify();
    }

    pub(super) fn tab_row(
        &self,
        width: f32,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let films =
            (!self.loading && self.error.is_none()).then(|| self.grid.films.len().to_string());
        let tabs = [
            ("Films & Series", Tab::Films, films),
            ("Cast & Crew", Tab::People, self.people.count()),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (label, tab, count))| {
            tab_strip::counted(
                ("search-tab", index),
                index,
                &browse_title(label),
                count,
                self.tab == tab,
                &self.tab_slide,
                &self.tabs[index],
                view,
                window,
            )
            .on_click(cx.listener(move |search, _, _, cx| search.pick_tab(tab, cx)))
        })
        .collect::<Vec<_>>();
        tab_strip::counted_strip(
            "search-tabs",
            "Search results",
            width,
            view,
            &self.tab_slide,
            window,
            tabs,
        )
    }

    pub(super) fn people_tab(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let people = match &self.people {
            Found::Waiting => return self.loader(view),
            Found::Failed => {
                let message = "Could not search cast and crew. Try again.".into();
                return self.alert(message, "Try again", view, cx);
            }
            Found::People(found) if found.people.is_empty() => {
                let message = format!("No cast or crew found for \u{201c}{}\u{201d}.", self.query);
                return self.alert(message, "Clear search", view, cx);
            }
            Found::People(found) => found.people.clone(),
        };
        self.people_focus
            .resize_with(people.len(), || cx.focus_handle());
        let col = view.column();
        let (across, size) = (portrait::across(col), portrait::card(col));
        let mut grid = div().mt(px(GRID_GAP)).flex().flex_col().gap(space::XXL);
        for (row, line) in people.chunks(across).enumerate() {
            let tiles = line.iter().enumerate().map(|(column, person)| {
                self.person_tile(row * across + column, person, size, view, window, cx)
            });
            let tiles = tiles.collect::<Vec<_>>();
            grid = grid.child(div().flex().card_gap().children(tiles));
        }
        grid
    }

    fn person_tile(
        &self,
        index: usize,
        person: &FoundPerson,
        size: (f32, f32),
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let services = self.state.read(cx).services.clone();
        let photo = match (&person.photo, &services) {
            (Some(url), Some(services)) if view.active => {
                // A portrait is taller than its frame, so it is asked for at the height that
                // covers, as the person's own page does.
                let (url, bounds) = (url.as_str(), (size.0, size.0 * 1.5));
                let image = self.images.update(cx, |images, cx| {
                    (!images.failed(url, bounds, window.scale_factor()))
                        .then(|| images.request(url, bounds, services, window, cx))
                });
                match image {
                    Some(Some(image)) => Photo::Ready(image.image),
                    Some(None) => Photo::Coming,
                    None => Photo::None,
                }
            }
            (Some(_), _) => Photo::Coming,
            (None, _) if person.described => Photo::None,
            (None, _) => crate::routes::explore::directors::photo(
                &person.name,
                None,
                size.0,
                &self.images,
                services.as_ref(),
                view,
                window,
                cx,
            ),
        };
        let role = person.role.map(str::to_owned);
        let route = Route::Person {
            name: person.name.clone(),
            role: role.clone(),
        };
        let tile = div()
            .id(("search-person", index))
            .group("search-person")
            .role(gpui::Role::Link)
            .aria_label(match &role {
                Some(role) => format!("{}, {role}", person.name),
                None => person.name.clone(),
            })
            .cursor_pointer()
            .w(px(size.0))
            .flex()
            .flex_col()
            .on_click(cx.listener(move |search, _, window, cx| {
                search.follow(route.clone(), window, cx);
            }))
            .child(portrait(&person.name, photo, size, TITLE))
            .child(portrait::caption("search-person", &person.name, role));
        let focus = &self.people_focus[index];
        focus_ring(
            tile,
            focus,
            view.theme,
            view.active,
            view.keyboard,
            0.0,
            window,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_show_by_themselves_only_when_no_film_was_found() {
        let person = FoundPerson {
            name: "Greta Lee".into(),
            role: None,
            photo: None,
            described: true,
        };
        let found = |people: Vec<FoundPerson>, more| Found::People(FoundPeople { people, more });
        let someone = found(vec![person], true);
        assert_eq!(settled(Tab::Films, false, false, &someone), Tab::People);
        assert_eq!(settled(Tab::Films, false, true, &someone), Tab::Films);
        assert_eq!(settled(Tab::Films, true, false, &someone), Tab::Films);
        let nobody = found(vec![], false);
        assert_eq!(settled(Tab::Films, false, false, &nobody), Tab::Films);
        assert_eq!(someone.count().as_deref(), Some("1+"));
        assert_eq!(nobody.count().as_deref(), Some("0"));
        assert_eq!(Found::Waiting.count(), None);
    }
}
