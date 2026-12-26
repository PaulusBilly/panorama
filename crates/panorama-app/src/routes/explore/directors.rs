//! Explore's Directors tab: square portraits, or the films of the one picked.
use super::*;
use crate::{
    filmography::Director,
    grid_page::{columns, span},
    portraits::{self, Lookup},
    theme::{
        Column,
        typography::{CAPTION, LABEL, TITLE},
    },
    ui::{
        browse_title,
        portrait::{Photo, portrait},
    },
};

/// Narrowest portrait: six across the 1440 window's column.
const TILE_MIN: f32 = 170.0;
const TILES_MAX: usize = 14;
/// Portraits held blank while the first directors are found.
const SKELETONS: usize = 18;
/// Under a portrait: the space, a name of two lines at most, and its count.
const TEXT_TOP: f32 = space::px(space::SM);
const TEXT: f32 = TEXT_TOP
    + 2.0 * LABEL.size * LABEL.line_height
    + space::px(space::XXS)
    + CAPTION.size * CAPTION.line_height;
const ROW_GAP: f32 = space::px(space::LG);

/// "3 titles", as the count under a portrait or over someone's films reads.
pub(crate) fn titles(count: usize) -> String {
    match count {
        1 => "1 title".into(),
        _ => format!("{count} titles"),
    }
}

/// How many portraits fit across, and the width of each.
fn tiles(col: Column) -> (usize, f32) {
    let count = columns(col.width, TILE_MIN, col.gap, TILES_MAX);
    (count, span(col.width, count, col.gap))
}

impl Explore {
    pub(super) fn directors_grid(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let col = view.column();
        let (across, width) = tiles(col);
        let waiting = self.directors.is_empty() && self.finding;
        let count = if waiting {
            SKELETONS
        } else {
            self.directors.len()
        };
        self.director_focus
            .resize_with(self.directors.len(), || cx.focus_handle());
        let stride = width + TEXT + ROW_GAP;
        let rows = count.div_ceil(across);
        let offset = self.top.offset(&self.scroll);
        let start = ((-offset / stride).floor().max(0.0) as usize)
            .saturating_sub(1)
            .min(rows);
        let end = (((view.height - offset) / stride).ceil().max(0.0) as usize + 1).min(rows);
        let mut grid = div()
            .relative()
            .w_full()
            .h(px((rows as f32 * stride - ROW_GAP).max(0.0)));
        for row in start..end {
            let mut line = div()
                .absolute()
                .top(px(row as f32 * stride))
                .left_0()
                .flex()
                .card_gap();
            for index in row * across..((row + 1) * across).min(count) {
                line = match self.directors.get(index).cloned() {
                    Some(director) => {
                        line.child(self.director_tile(index, &director, width, view, window, cx))
                    }
                    None => line.child(portrait("", Photo::Coming, (width, width), TITLE)),
                };
            }
            grid = grid.child(line);
        }
        grid
    }

    fn director_tile(
        &self,
        index: usize,
        director: &Director,
        width: f32,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = view.theme;
        let services = self.state.read(cx).services.clone();
        let photo = photo(
            &director.name,
            director.photo.as_ref(),
            width,
            &self.images,
            services.as_ref(),
            view,
            window,
            cx,
        );
        // TMDB's count is everything they directed; until it answers there is none, so the
        // number never changes under the reader.
        let count = match portraits::lookup(&director.name, services.as_ref(), cx) {
            Lookup::Pending => None,
            Lookup::Settled(found) => Some(found.directed.unwrap_or(director.titles)),
        };
        let count = count.map(titles);
        let name = director.name.clone();
        let tile = div()
            .id(("director", index))
            .group("director")
            .role(gpui::Role::Link)
            .aria_label(match &count {
                Some(count) => format!("{name}, {count}"),
                None => name.clone(),
            })
            .cursor_pointer()
            .w(px(width))
            .flex()
            .flex_col()
            .on_click(cx.listener(move |explore, _, window, cx| {
                let route = Route::Explore {
                    tab: ExploreTab::Directors,
                    genre: None,
                    director: Some(name.clone()),
                };
                explore.follow(route, window, cx);
            }))
            .child(portrait(&director.name, photo, (width, width), TITLE))
            .child(
                div()
                    .pt(px(TEXT_TOP))
                    .pr(space::SM)
                    .flex()
                    .flex_col()
                    .gap(space::XXS)
                    .child(
                        div()
                            .label()
                            .text_color(theme.ink)
                            .line_clamp(2)
                            .group_hover("director", |style| style.underline())
                            .child(browse_title(&director.name)),
                    )
                    .children(count.map(|count| {
                        div()
                            .caption()
                            .text_color(theme.ink_muted)
                            .child(browse_title(&count))
                    })),
            );
        focus_ring(
            tile,
            &self.director_focus[index],
            theme,
            view.active,
            view.keyboard,
            0.0,
            window,
        )
    }

    /// The director picked, with the way back to all of them and on to their page.
    pub(super) fn director_filter(
        &self,
        name: &str,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let chip = crate::ui::pill::chip(
            div()
                .id("director-clear")
                .role(gpui::Role::Button)
                .aria_label(format!("Clear {name}"))
                .on_click(cx.listener(|explore, _, window, cx| {
                    explore.pick_tab(ExploreTab::Directors, window, cx)
                })),
            browse_title(name),
        );
        let route = Route::person(name, "Director");
        let profile =
            div()
                .id("director-profile")
                .role(gpui::Role::Link)
                .aria_label(format!("{name}, full profile"))
                .flex_none()
                .flex()
                .items_center()
                .gap(space::XS)
                .label()
                .text_color(theme.ink_muted)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.ink))
                .on_click(cx.listener(move |explore, _, window, cx| {
                    explore.follow(route.clone(), window, cx)
                }))
                .child("Full profile →");
        let ring = |element, focus| {
            focus_ring(
                element,
                focus,
                theme,
                view.active,
                view.keyboard,
                0.0,
                window,
            )
        };
        div()
            .h(px(CONTROLS))
            .flex()
            .items_center()
            .gap(space::LG)
            .child(ring(chip, &self.clear))
            .child(ring(profile, &self.profile))
    }
}

/// Someone's portrait `width` across: TMDB's, else the photo an addon sent with a film, else
/// none. Shared with the person page.
#[allow(clippy::too_many_arguments)]
pub(crate) fn photo(
    name: &str,
    sent: Option<&url::Url>,
    width: f32,
    images: &Entity<ImageCache>,
    services: Option<&Arc<crate::services::Services>>,
    view: ViewSettings,
    window: &Window,
    cx: &mut gpui::App,
) -> Photo {
    if !view.active {
        return Photo::Coming;
    }
    let found = match portraits::lookup(name, services, cx) {
        Lookup::Pending if sent.is_none() => return Photo::Coming,
        Lookup::Pending => None,
        Lookup::Settled(found) => found.portrait,
    };
    let Some(services) = services else {
        return Photo::Coming;
    };
    // A portrait is taller than its square frame, so it is asked for at the height that covers.
    let bounds = (width, width * 1.5);
    for url in found.iter().chain(sent) {
        let failed = images.update(cx, |images, _| {
            images.failed(url.as_str(), bounds, window.scale_factor())
        });
        if failed {
            continue;
        }
        let image = images.update(cx, |images, cx| {
            images.request(url.as_str(), bounds, services, window, cx)
        });
        return image.map_or(Photo::Coming, |image| Photo::Ready(image.image));
    }
    Photo::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_portraits_cross_the_1440_window_and_fewer_a_narrow_one() {
        for (window, across) in [
            (960.0, 4),
            (1024.0, 4),
            (1280.0, 6),
            (1440.0, 6),
            (1920.0, 8),
        ] {
            let (count, width) = tiles(Column::at(window));
            assert_eq!(count, across, "{window}");
            assert!(width >= TILE_MIN, "{window}: {width}");
        }
        assert_eq!(
            (titles(1), titles(12)),
            ("1 title".into(), "12 titles".into())
        );
    }
}
