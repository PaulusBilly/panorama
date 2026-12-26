use crate::a11y::Spoken;
use crate::theme::space;
use crate::{
    button::{Button, Icon, Size},
    film_card::fade_in,
    film_grid::{NextCard, PreviousCard},
    home_layout::ViewSettings,
    image_cache::CachedImage,
    routes::home::{Home, lineup::Featured},
    theme::{
        Column, Theme,
        scrim::{Edge, scrim},
        typography::{BODY, SUBHEADING, TypeStyle},
    },
};
use gpui::{
    Context, Div, FocusHandle, FontFeatures, RenderImage, Window, div, img, prelude::*, px,
    relative,
};
use std::sync::Arc;

const TOP: f32 = 72.0;
const ORIGINAL_GAP: f32 = space::px(space::SM);
const CREDITS_GAP: f32 = space::px(space::LG);
/// The credits' gap under a foreign title, which belongs with them more than the title does.
const CREDITS_GAP_AFTER_ORIGINAL: f32 = space::px(space::SM);
const PLACE_GAP: f32 = space::px(space::XXS);
const ACTIONS_GAP: f32 = space::px(space::XL);
/// The band between the hero and the first row.
pub const ROW_GAP: f32 = space::px(space::X3L);
/// How fast a hero's image scrolls against the page: half, so it falls behind the words.
const PARALLAX: f32 = 0.5;

/// How far a page has scrolled, within its range. A wheel past either end reads beyond it until
/// the next layout clamps it, which would jolt anything placed from it.
pub fn scrolled(scroll: &gpui::ScrollHandle) -> f32 {
    crate::carousel::clamped(scroll.offset().y, f32::from(scroll.max_offset().y).max(0.0))
}

/// How far a hero's image has moved up once the page has scrolled `top`. Without motion it
/// moves with the page.
pub fn parallax(top: f32, reduced: bool) -> f32 {
    if reduced { top } else { top * PARALLAX }
}
pub const FOLD_PAD: f32 = 48.0;
/// Share of the window the hero takes, leaving the Continue row in view beneath it.
const HERO_SHARE: f32 = 0.72;
/// The film page has more room than the home hero, so its logo cap is larger.
pub const FILM_LOGO: (f32, f32) = (370.0, 112.0);
pub const LOGO: (f32, f32) = (200.0, 80.0);

pub struct HeroFocus {
    pub primary: FocusHandle,
    pub save: FocusHandle,
    pub together: FocusHandle,
}

impl HeroFocus {
    pub fn new(cx: &mut gpui::App) -> Self {
        Self {
            primary: cx.focus_handle(),
            save: cx.focus_handle(),
            together: cx.focus_handle(),
        }
    }
    /// The last action in Tab order: Watch together when it is shown, else save, else play.
    pub fn last(&self, signed_in: bool, together: bool) -> &FocusHandle {
        match (signed_in, together) {
            (true, true) => &self.together,
            (true, false) => &self.save,
            (false, _) => &self.primary,
        }
    }
}

pub struct HeroState {
    pub logo: Option<CachedImage>,
    /// A logo is on its way, so the text title is held back rather than swapped.
    pub logo_pending: bool,
    pub signed_in: bool,
    /// Offer Watch together: signed in and not already in a party.
    pub together: bool,
    pub saved: bool,
    pub saving: bool,
}

/// Pill height for the window: compact under 700 px so the actions fit the column.
fn compact(width: f32) -> bool {
    width <= 700.0
}

/// Height of the hero: most of the window, or more when the title block needs it. The title
/// is budgeted at two lines (it is clamped there) and the block sits at the bottom, so a
/// one-line title just leaves more backdrop above it.
pub fn height(view: ViewSettings) -> f32 {
    let title = crate::theme::typography::display(view.width);
    let line = |style: TypeStyle| style.size * style.line_height;
    let block = (2.0 * title.size * title.line_height).max(LOGO.1)
        + ORIGINAL_GAP
        + line(SUBHEADING)
        + CREDITS_GAP
        + line(SUBHEADING)
        + 2.0 * (PLACE_GAP + line(BODY))
        + ACTIONS_GAP
        + if compact(view.width) {
            Size::Compact
        } else {
            Size::Regular
        }
        .height();
    (view.height * HERO_SHARE).max(TOP + block + ROW_GAP)
}

/// Height of the first viewport: the hero, then the Continue row on the canvas below it.
pub fn fold(view: ViewSettings, row_height: Option<f32>) -> f32 {
    height(view) + row_height.map_or(0.0, |row| row + FOLD_PAD)
}

/// Full-width artwork behind the hero, from x = 0 so it runs under the sidebar.
/// With no image the canvas shows through and the layout stays put.
pub fn backdrop(art: Option<(CachedImage, bool)>, bounds: (f32, f32), reduced: bool) -> Div {
    let frame = div().absolute().inset_0();
    match art {
        Some((image, poster)) => {
            let fade = fade_in(&image, reduced);
            frame.child(cover(image.image, bounds, poster, 1.0).opacity(fade))
        }
        None => frame,
    }
}

/// Canvas-coloured gradients that keep the title, actions and row legible on any still: a left
/// scrim behind the hero copy, and a bottom scrim that lands exactly on the canvas so the
/// catalog below continues without a seam.
pub fn scrims(theme: Theme, col: Column, width: f32) -> Div {
    // The copy spans up to 760 px from the gutter; the left scrim covers it on narrow windows,
    // where 65% of the width alone would leave the title's end on bare artwork.
    let left = (0.65 * width).max(col.left + col.width.min(760.0) * 0.8);
    div()
        .absolute()
        .inset_0()
        .child(scrim(theme, Edge::Left, px(left), 0.92))
        .child(scrim(theme, Edge::Bottom, relative(0.4), 1.0))
}

pub fn render(
    featured: Featured<'_>,
    state: HeroState,
    focus: &HeroFocus,
    view: ViewSettings,
    window: &Window,
    cx: &mut Context<Home>,
) -> Div {
    let theme = view.theme;
    let film = featured.film();
    let col = view.column();
    let mut title = div()
        .flex()
        .flex_col()
        .max_w(px(col.width.min(760.0)))
        .child(
            // The title may show as a logo, which nothing would read.
            div()
                .id("hero-title")
                .titled(film.name.clone(), 1)
                .absolute()
                .size(px(1.0)),
        );
    if let Some(logo) = state.logo {
        let size = logo.image.size(0);
        let width = size.width.0 as f32 / window.scale_factor();
        let height = size.height.0 as f32 / window.scale_factor();
        let ratio = (LOGO.0 / width).min(LOGO.1 / height).min(1.0);
        title = title.child(img(logo.image).w(px(width * ratio)).h(px(height * ratio)));
    } else if !state.logo_pending {
        title = title.child(
            crate::theme::typography::display(view.width)
                .apply(div())
                .line_clamp(2)
                .child(crate::ui::film_title(&film.name)),
        );
    }
    title = title.child(byline(film, None, view.reduced));
    if film.kind != panorama_core::addons::Kind::Movie {
        // Kept while empty: a show's episodes arrive after its card.
        title = title.child(
            BODY.apply(div())
                .mt(px(PLACE_GAP))
                .min_h(px(BODY.size * BODY.line_height))
                .line_clamp(1)
                .children(featured.about().map(crate::a11y::said)),
        );
    }

    let compact = compact(view.width);
    let size = |button: Button| if compact { button.compact() } else { button };
    let play = film.clone();
    let resume = featured.resume();
    let left = resume
        .as_ref()
        .filter(|point| point.offset_secs > 0.0)
        .and_then(|point| {
            crate::film_display::format_time_left(point.offset_secs, Some(point.duration_secs))
        });
    let mut primary = Button::primary(
        "hero-primary",
        left.clone()
            .unwrap_or_else(|| featured.action_label().into_owned()),
    );
    if let (Some(point), Some(_)) = (&resume, &left) {
        primary = primary.progress(point.progress());
    }
    let primary = size(
        primary
            .leading(Icon::Play)
            .aria_label(match &left {
                Some(time) => format!("Continue {}, {time} left", film.name),
                None => format!("{} {}", featured.action_label(), film.name),
            })
            .focus(&focus.primary, view.keyboard)
            .tab_stop(view.active)
            .on_click(cx.listener(move |home, _, window, cx| {
                home.play(play.clone(), resume.clone(), window, cx)
            })),
    );
    let save = state.signed_in.then(|| {
        let target = film.clone();
        size(
            Button::round(
                "hero-save",
                if state.saved { Icon::Check } else { Icon::Plus },
                if state.saved {
                    format!("Remove {} from watchlist", film.name)
                } else {
                    format!("Add {} to watchlist", film.name)
                },
            )
            .busy(state.saving)
            .reduced_motion(view.reduced)
            .focus(&focus.save, view.keyboard)
            .tab_stop(view.active)
            .on_click(cx.listener(move |home, _, _, cx| home.toggle_saved(&target, cx))),
        )
    });
    // Hosting needs a source, which only the film page resolves, so this opens it to host there.
    let together = (state.signed_in && state.together).then(|| {
        let target = film.clone();
        size(
            Button::round(
                "hero-watch-together",
                Icon::Users,
                format!("Watch {} together", film.name),
            )
            .focus(&focus.together, view.keyboard)
            .tab_stop(view.active)
            .on_click(cx.listener(move |home, _, window, cx| {
                home.watch_together(target.clone(), window, cx)
            })),
        )
    });
    let last = |button: Button| {
        div()
            .key_context("PanoramaCard")
            .on_action(
                cx.listener(|home, _: &NextCard, window, cx| home.focus_below_hero(window, cx)),
            )
            .on_action(cx.listener(|_, _: &PreviousCard, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            }))
            .child(button)
    };
    let actions = div()
        .mt(px(ACTIONS_GAP))
        .flex()
        .items_center()
        .gap(space::MD);
    let actions = match (save, together) {
        (Some(save), Some(together)) => actions.child(primary).child(save).child(last(together)),
        (Some(save), None) => actions.child(primary).child(last(save)),
        _ => actions.child(last(primary)),
    };
    div()
        .text_color(theme.ink)
        .flex()
        .flex_col()
        .child(title)
        .child(actions)
}

/// Everything under a film's display title, shared by the home hero and the film page: the
/// original-language title when it differs, then director, origin and year. The credit rows keep
/// their height while empty, so details arriving after the catalog card never move the title.
/// `directors` replaces the plain names, for a page that links them.
pub fn byline(
    film: &panorama_core::addons::FilmDetails,
    directors: Option<Vec<Div>>,
    reduced: bool,
) -> Div {
    let original = film
        .original_name
        .as_deref()
        .filter(|original| !original.eq_ignore_ascii_case(&film.name))
        .map(|original| {
            SUBHEADING
                .apply(div())
                .mt(px(ORIGINAL_GAP))
                .line_clamp(1)
                .id("film-original-title")
                .spoken(original.to_owned())
                .child(crate::ui::film_title(original))
        });
    let credits_gap = if original.is_some() {
        CREDITS_GAP_AFTER_ORIGINAL
    } else {
        CREDITS_GAP
    };
    div()
        .flex()
        .flex_col()
        .font_features(FontFeatures(Arc::new(vec![
            ("tnum".into(), 1),
            ("kern".into(), 1),
        ])))
        .children(original)
        .child(credits(film, credits_gap, directors, reduced))
}

/// `names` with a comma after each but the last, for a row that wraps between them.
pub fn listed(names: impl ExactSizeIterator<Item = impl IntoElement>) -> Vec<Div> {
    let last = names.len().saturating_sub(1);
    names
        .enumerate()
        .map(|(index, name)| {
            div()
                .max_w_full()
                .flex()
                .child(name)
                .when(index < last, |item| item.child(","))
        })
        .collect()
}

/// Director, then origin and year, `gap` under whatever sits above them. "Directed by" and the
/// names run on as one sentence: what doesn't fit goes back to the leading edge.
pub fn credits(
    film: &panorama_core::addons::FilmDetails,
    gap: f32,
    directors: Option<Vec<Div>>,
    reduced: bool,
) -> Div {
    let line = |style: TypeStyle| px(style.size * style.line_height);
    let year = crate::film_card::first_year(film);
    let country = film
        .origin_country
        .as_deref()
        .and_then(panorama_core::addons::country_name);
    let place = [country.as_deref(), year.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
    div()
        .flex()
        .flex_col()
        .font_features(FontFeatures(Arc::new(vec![
            ("tnum".into(), 1),
            ("kern".into(), 1),
        ])))
        .child(
            div()
                // design-system: CREDITS_GAP or CREDITS_GAP_AFTER_ORIGINAL, both steps
                .mt(px(gap))
                // Nobody to name leaves no hole; until that is known the row keeps its height.
                .when(!crate::series_directors::unknown(film), |row| {
                    row.min_h(line(SUBHEADING))
                })
                .flex()
                .flex_wrap()
                .items_baseline()
                .gap_x(space::XS)
                .opacity(crate::series_directors::arrived(film, reduced))
                .when_some(crate::series_directors::names(film), |row, names| {
                    let names = directors.unwrap_or_else(|| {
                        listed(names.iter().map(|name| crate::a11y::said(name.clone())))
                    });
                    row.child(BODY.apply(div()).child(crate::a11y::said("Directed by")))
                        .children(names.into_iter().map(|name| SUBHEADING.apply(name)))
                }),
        )
        .child(
            BODY.apply(div())
                .mt(px(PLACE_GAP))
                .min_h(line(BODY))
                .when(!place.is_empty(), |line| {
                    line.child(crate::a11y::said(place))
                }),
        )
}

/// CSS cover with explicit 50% 28% positioning for poster fallback.
pub fn cover(image: Arc<RenderImage>, bounds: (f32, f32), poster: bool, scale: f32) -> Div {
    let size = image.size(0);
    let ratio = (bounds.0 / size.width.0 as f32).max(bounds.1 / size.height.0 as f32) * scale;
    let width = size.width.0 as f32 * ratio;
    let height = size.height.0 as f32 * ratio;
    div().absolute().inset_0().overflow_hidden().child(
        img(image)
            .absolute()
            .w(px(width))
            .h(px(height))
            .left(px((bounds.0 - width) * 0.5))
            .top(px((bounds.1 - height) * if poster { 0.28 } else { 0.5 })),
    )
}
