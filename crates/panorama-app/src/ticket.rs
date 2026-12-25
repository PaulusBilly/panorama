//! The hover preview's details, set like an admission ticket: labelled fields in two rows over
//! the perforation, then the stub with Watch and the synopsis as its fine print.
use crate::theme::space;
use crate::{
    ratings::Rating,
    router::Route,
    theme::{DURATION_DELIBERATE, Theme, Typography, motion::EASE_OUT, typography},
    transition::bezier,
    ui,
};
use gpui::{Animation, AnimationExt, Div, Stateful, div, prelude::*, px};
use panorama_core::addons::FilmDetails;

/// Field label over each value, and the value: the caption and body roles, whose sizes the
/// heights below are measured from.
const LABEL: typography::TypeStyle = typography::CAPTION;
const VALUE: typography::TypeStyle = typography::BODY;
/// One label line.
const LABEL_HEIGHT: f32 = LABEL.size * LABEL.line_height;
/// Space between the two rows of fields.
const ROW_GAP: f32 = space::px(space::LG);
/// Below the second row, down to the perforation.
const BOTTOM: f32 = space::px(space::XL);
/// Space between columns.
const COLUMN_GAP: f32 = space::px(space::LG);
/// The date column: the widest date ("Aug 30, 2000" is 84).
const DATE_WIDTH: f32 = 88.0;
/// The runtime column: its label in capitals (52), wider than any runtime.
const RUNTIME_WIDTH: f32 = 56.0;
/// The ratings, under Date and Runtime together, in three equal columns of their own: each holds a
/// star and a number (36) or "100%".
const RATINGS_WIDTH: f32 = DATE_WIDTH + COLUMN_GAP + RUNTIME_WIDTH;
const RATING_WIDTH: f32 = (RATINGS_WIDTH - 2.0 * COLUMN_GAP) / 3.0;

/// One value line.
const VALUE_HEIGHT: f32 = VALUE.size * VALUE.line_height;

/// The directors, one to a line: two at most, the second counting any more as `+N`.
fn directors(film: &FilmDetails) -> Vec<String> {
    let names = crate::series_directors::names(film).unwrap_or_default();
    match &names[..] {
        [first, second, rest @ ..] if !rest.is_empty() => {
            vec![first.clone(), format!("{second} +{}", rest.len())]
        }
        names => names.to_vec(),
    }
}

/// Height of the first row: a label over as many lines as there are directors.
fn first_row(film: &FilmDetails) -> f32 {
    LABEL_HEIGHT + directors(film).len().max(1) as f32 * VALUE_HEIGHT
}

/// Height of the fields block, from the artwork's bottom edge to the perforation. Known before
/// text is laid out, as every value holds to its lines, so the perforation can be drawn with it.
pub fn fields_height(film: &FilmDetails) -> f32 {
    first_row(film) + ROW_GAP + LABEL_HEIGHT + VALUE_HEIGHT + BOTTOM
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `2026-11-06`, or a timestamp that starts so, as `Nov 6, 2026`.
pub fn date(text: &str) -> Option<String> {
    let mut parts = text.get(..10)?.split('-');
    let year: u32 = parts.next()?.parse().ok()?;
    let month: usize = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let month = MONTHS.get(month.checked_sub(1)?)?;
    (1..=31)
        .contains(&day)
        .then(|| format!("{month} {day}, {year}"))
}

/// The release date when the addon sends one, as `Nov 6, 2026`, else its year.
pub fn released(film: &FilmDetails) -> Option<String> {
    let date = film.released.as_deref().and_then(date);
    date.or_else(|| film.release_info.clone())
}

/// `102 min` or `1h42min` as `1h 42m`, the way the hero reads; anything else as the addon
/// wrote it.
pub fn runtime(film: &FilmDetails) -> Option<String> {
    let text = film.runtime.as_deref()?.trim();
    let compact = text.to_lowercase().replace(' ', "");
    let (hours, rest) = compact.split_once('h').unwrap_or(("0", &compact));
    let rest = rest.trim_end_matches("in").trim_end_matches('m');
    let minutes = hours.parse::<u32>().ok().zip(if rest.is_empty() {
        Some(0)
    } else {
        rest.parse::<u32>().ok()
    });
    let minutes = minutes
        .map(|(hours, minutes)| hours * 60 + minutes)
        .filter(|&minutes| minutes > 0);
    Some(match minutes {
        Some(minutes) if minutes >= 60 && minutes % 60 == 0 => format!("{}h", minutes / 60),
        Some(minutes) if minutes >= 60 => format!("{}h {}m", minutes / 60, minutes % 60),
        Some(minutes) => format!("{minutes}m"),
        None => text.to_owned(),
    })
}

/// A field's text value; a missing one keeps its place with a dash, so the columns never shift
/// between films.
fn text(value: Option<String>, theme: Theme) -> Div {
    let (text, ink) = match value {
        Some(value) => (value, theme.ink),
        None => ("—".to_owned(), theme.ink_muted),
    };
    VALUE
        .apply(div())
        .text_color(ink)
        .whitespace_nowrap()
        .child(text)
}

/// The rating, labelled by the logo of whose it is.
fn rating_field(rating: &Rating, theme: Theme) -> Div {
    labelled(
        div()
            .h(px(LABEL_HEIGHT))
            .flex()
            .items_center()
            .child(ui::rating::logo(rating)),
        ui::rating::value(rating, theme),
    )
}

fn label(text: gpui::SharedString, theme: Theme) -> Div {
    LABEL
        .apply(div())
        .text_color(theme.ink_muted)
        .whitespace_nowrap()
        .child(text)
}

/// A label directly over its value, their line heights the only space between, so the pair reads
/// as one against the gap to the next row.
fn labelled(label: Div, value: Div) -> Div {
    div().min_w_0().flex().flex_col().child(label).child(value)
}

/// One field under a label in capitals.
fn field(name: &str, value: Div, theme: Theme) -> Div {
    labelled(label(ui::ticket_label(name), theme), value)
}

/// The fields in two rows: director, date and runtime, then genre and up to three ratings.
/// `link` makes a director's name or a genre open its page.
pub fn fields(
    film: &FilmDetails,
    ratings: &[Rating],
    instant: bool,
    theme: Theme,
    link: &dyn Fn(Route, Stateful<Div>) -> Stateful<Div>,
) -> Div {
    let linked = |id: (&'static str, usize), shown: String, label: &str, route: Route| {
        let text = ui::text_link(id, shown, label.to_owned());
        link(route, VALUE.apply(text))
            .text_color(theme.ink)
            .max_w_full()
            .truncate()
    };
    let genre = if film.genres.is_empty() {
        text(None, theme)
    } else {
        let shown = film.genres.iter().take(2).enumerate();
        let last = film.genres.len().min(2) - 1;
        div().flex().children(shown.map(|(index, genre)| {
            let comma = if index < last { "," } else { "" };
            linked(
                ("ticket-genre", index),
                format!("{genre}{comma}"),
                genre,
                Route::genre(genre),
            )
            .when(index > 0, |genre| genre.ml(space::XS))
        }))
    };
    // Ratings still being asked for stay out of sight, then fade in whole unless `instant`.
    let ratings = ratings.iter().enumerate().map(|(index, rating)| {
        let rating = rating_field(rating, theme).w(px(RATING_WIDTH)).flex_none();
        if instant {
            return rating.into_any_element();
        }
        rating
            .with_animation(
                gpui::SharedString::from(format!("ticket-rating-{index}-{}", film.id)),
                Animation::new(DURATION_DELIBERATE).with_easing(|time| bezier(time, EASE_OUT)),
                |field, delta| field.opacity(delta),
            )
            .into_any_element()
    });
    // Date, Runtime and the ratings have fixed widths and the director's column takes the rest, so
    // every ticket's fields start at the same place whatever the film's names say.
    let row = || div().flex().gap(px(COLUMN_GAP));
    // The first row takes the directors' height, so the second stays level with the perforation.
    let first = first_row(film);
    let lines = directors(film);
    let names = crate::series_directors::names(film).unwrap_or_default();
    let director = if lines.is_empty() {
        text(None, theme)
    } else {
        div().flex().flex_col().items_start().children(
            lines
                .into_iter()
                .zip(names.iter())
                .enumerate()
                .map(|(index, (line, name))| {
                    linked(
                        ("ticket-director", index),
                        line,
                        name,
                        Route::person(name, "Director"),
                    )
                }),
        )
    };
    div()
        // Nothing above the first row: the title's caption already pads the artwork's edge.
        .h(px(fields_height(film)))
        .flex()
        .flex_col()
        .gap(px(ROW_GAP))
        .child(
            row()
                .h(px(first))
                .flex_none()
                .child(field("Director", director, theme).flex_1())
                .child(
                    field("Date", text(released(film), theme), theme)
                        .flex_none()
                        .w(px(DATE_WIDTH)),
                )
                .child(
                    field("Runtime", text(runtime(film), theme).truncate(), theme)
                        .flex_none()
                        .w(px(RUNTIME_WIDTH)),
                ),
        )
        .child(
            row().child(field("Genre", genre, theme).flex_1()).child(
                div()
                    .flex_none()
                    .w(px(RATINGS_WIDTH))
                    .flex()
                    .gap(px(COLUMN_GAP))
                    .children(ratings),
            ),
        )
}

/// The synopsis set as the stub's fine print, beside Watch.
pub fn fine_print(film: &FilmDetails, theme: Theme) -> Option<Div> {
    film.description.clone().map(|text| {
        div()
            .flex_1()
            .min_w_0()
            .caption()
            .text_color(theme.ink_muted)
            .line_clamp(4)
            .child(text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn film(released: Option<&str>, info: Option<&str>, runtime: Option<&str>) -> FilmDetails {
        serde_json::from_value(serde_json::json!({
            "id": "tt1", "name": "Film", "release_info": info, "released": released,
            "runtime": runtime, "genres": [], "description": null, "director": [], "cast": [],
            "poster": null, "background": null, "logo": null, "imdb_rating": null, "links": []
        }))
        .expect("film")
    }

    #[test]
    fn a_release_date_reads_in_full_and_falls_back_to_the_year() {
        assert_eq!(
            released(&film(Some("2026-11-06T00:00:00.000Z"), Some("2026"), None)).as_deref(),
            Some("Nov 6, 2026")
        );
        assert_eq!(
            released(&film(None, Some("2024–"), None)).as_deref(),
            Some("2024–")
        );
        assert_eq!(
            released(&film(Some("2026-13-01"), Some("2026"), None)).as_deref(),
            Some("2026")
        );
    }

    #[test]
    fn minutes_read_as_hours_and_minutes() {
        let runtime_of = |text| runtime(&film(None, None, Some(text)));
        assert_eq!(runtime_of("102 min").as_deref(), Some("1h 42m"));
        assert_eq!(runtime_of("120 min").as_deref(), Some("2h"));
        assert_eq!(runtime_of("45min").as_deref(), Some("45m"));
        assert_eq!(runtime_of("2h 10m").as_deref(), Some("2h 10m"));
        assert_eq!(runtime_of("2h17min").as_deref(), Some("2h 17m"));
        assert_eq!(runtime_of("2h").as_deref(), Some("2h"));
        assert_eq!(runtime_of("N/A").as_deref(), Some("N/A"));
    }

    #[test]
    fn directors_stack_two_to_a_field() {
        let with = |names: &[&str]| {
            let mut film = film(None, None, None);
            film.director = names.iter().map(|name| (*name).to_owned()).collect();
            film
        };
        let one = with(&["Charlotte Wells"]);
        // A film with no director keeps the line a director would take.
        assert_eq!(fields_height(&with(&[])), fields_height(&one));
        let two = with(&["Januel Mercado", "Joel Crawford"]);
        assert_eq!(directors(&two), ["Januel Mercado", "Joel Crawford"]);
        assert!((fields_height(&two) - fields_height(&one) - VALUE_HEIGHT).abs() < 0.01);
        let four = with(&["A", "B", "C", "D"]);
        assert_eq!(directors(&four), ["A", "B +2"]);
        assert_eq!(fields_height(&four), fields_height(&two));
    }
}
