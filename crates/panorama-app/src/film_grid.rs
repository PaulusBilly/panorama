use crate::theme::Place;
use crate::theme::space;
use crate::{
    artwork::{self, Lookup},
    button::{Button, Icon},
    film_card::{self, CardProps},
    home_layout::{Grid, TILE_RATIO, ViewSettings},
    image_cache::{CachedImage, ImageCache},
    ratings::Rating,
    router::Route,
    routes::explore::directors::titles,
    services::Services,
    theme::{Column, Theme, motion::*},
    ticket,
    trailer_preview::{Handoff, TrailerPreview},
    transition::Tween,
    ui::{browse_title, section_header},
    zoom::CardArt,
};
use gpui::{
    App, Bounds, Context, Div, Entity, FocusHandle, PathBuilder, Pixels, Point, ScrollHandle,
    Window, div, linear_color_stop, linear_gradient, point, prelude::*, px, relative, size,
};
use panorama_core::{addons::FilmDetails, mdblist::SHARED_BATCH};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

pub mod sections;
use sections::{Layout, Section, keys};

gpui::actions!(panorama_card, [NextCard, PreviousCard]);

const SKELETONS: usize = 9;
/// How long the pointer rests on a card before its preview opens.
pub(crate) const DWELL: Duration = Duration::from_millis(500);
/// How long the pointer rests on a card before its trailer is looked up, ahead of the lift.
const WARM: Duration = Duration::from_millis(150);
/// The preview's artwork grows by this fraction of the tile.
const LIFT: f32 = 0.08;

/// The hover preview: `DWELL` after the pointer enters a card, a larger card opens with its details.
#[derive(Clone, Copy)]
enum Preview {
    Closed,
    Dwelling { index: usize, since: Instant },
    Open { index: usize, tween: Tween },
}

impl Preview {
    fn hover(self, index: usize, over: bool, now: Instant) -> Self {
        match (over, self) {
            (true, Self::Open { index: open, .. }) if open == index => self,
            (true, _) => Self::Dwelling { index, since: now },
            (
                false,
                Self::Dwelling {
                    index: dwelling, ..
                },
            ) if dwelling == index => Self::Closed,
            (false, _) => self,
        }
    }
    fn leave(self, index: usize) -> Self {
        match self {
            Self::Open { index: open, .. } if open == index => Self::Closed,
            _ => self,
        }
    }
    fn tick(self, now: Instant) -> Self {
        match self {
            Self::Dwelling { index, since } if now.duration_since(since) >= DWELL => {
                let mut tween = Tween::fixed(0.0);
                tween.retarget(1.0, DURATION_STANDARD, Some(EASE_EDITORIAL), now);
                Self::Open { index, tween }
            }
            _ => self,
        }
    }
    #[cfg(test)]
    fn open(self) -> Option<usize> {
        match self {
            Self::Open { index, .. } => Some(index),
            _ => None,
        }
    }
}

/// A view that owns a `FilmGrid`; card listeners call back into it.
pub trait GridHost: Sized + 'static {
    fn film_grid(&mut self) -> &mut FilmGrid;
    /// Move focus off card `index`, forward or backward, wrapping at the grid's ends.
    fn focus_card(
        &mut self,
        index: usize,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    /// The pointer entered card `index`.
    fn hover_card(&mut self, _index: usize, _window: &Window, _cx: &mut Context<Self>) {}
    /// A menu is open, so hovering a card opens no preview over it.
    fn previews_blocked(&self) -> bool {
        false
    }
    fn open_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>);
    /// Open from a clicked preview, for hosts that can hold still while its artwork grows.
    fn zoom_film(
        &mut self,
        film: FilmDetails,
        _card: CardArt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_film(film, window, cx);
    }
    /// Go to the page of a director or genre picked on a lifted card.
    fn follow(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>);
    /// Open the film and let it start playback.
    fn play_film(&mut self, film: FilmDetails, window: &mut Window, cx: &mut Context<Self>);
}

/// Virtualised film-card grid with focus handles and the hover preview. Owned per entity.
pub struct FilmGrid {
    pub films: Arc<[FilmDetails]>,
    /// The headings the films are under; empty for one run of cards.
    pub sections: Arc<[Section]>,
    /// A line over each card's title, by index; empty for none.
    notes: Arc<[Option<String>]>,
    cards: Vec<FocusHandle>,
    spare: FocusHandle,
    watch: FocusHandle,
    preview: Preview,
    /// A preview that was left, settling back onto its card.
    fading: Option<(usize, Tween)>,
    /// Captures pin the first card's preview; the real pointer must not move it.
    pinned: bool,
    /// The rows' top-left in the window, written during paint for clicks to read.
    origin: Rc<Cell<Point<Pixels>>>,
    /// The card a film page just landed on, set by the host each frame.
    pub quiet: Option<crate::zoom::Quiet>,
    /// The previewed film's ratings, read each frame by [`FilmGrid::sync_rating`].
    ratings: Vec<Rating>,
    /// The card [`FilmGrid::rating`] belongs to, and whether its rating arrived after the
    /// preview opened. One already known on opening shows with the rest of the ticket; only a
    /// late one fades in.
    rating_for: Option<(usize, bool)>,
    /// The open or settling preview's trailer, by card index.
    trailer: Option<(usize, TrailerPreview)>,
    /// The card whose trailer went on to its film page; it starts no other while still open.
    handed: Option<usize>,
    /// Lets a capture's pinned preview play its trailer.
    pub capture_trailer: bool,
    /// Has a capture open the pinned card once its trailer shows, as a click would.
    pub capture_open: bool,
    capture_opened: Cell<bool>,
    /// Titles fade in together when films take the placeholders' place.
    arriving: Tween,
}

impl FilmGrid {
    /// Read the rating of the film whose preview is open or settling.
    pub fn sync_rating(&mut self) {
        let index = match self.preview {
            Preview::Open { index, .. } => Some(index),
            _ => self.fading.map(|(index, _)| index),
        };
        self.ratings = index
            .and_then(|index| self.films.get(index))
            .map(crate::ratings::shown)
            .unwrap_or_default();
        let found = !self.ratings.is_empty();
        self.rating_for = index.map(|index| match self.rating_for {
            Some((current, late)) if current == index => (index, late),
            _ => (index, !found),
        });
    }

    /// An empty grid; `hover_first` opens the first card's preview at once, for captures.
    pub fn new(hover_first: bool, cx: &mut App) -> Self {
        Self {
            films: Arc::from([]),
            sections: Arc::from([]),
            notes: Arc::from([]),
            cards: Vec::new(),
            spare: cx.focus_handle(),
            watch: cx.focus_handle(),
            preview: if hover_first {
                Preview::Open {
                    index: 0,
                    tween: Tween::fixed(1.0),
                }
            } else {
                Preview::Closed
            },
            fading: None,
            pinned: hover_first,
            origin: Rc::default(),
            quiet: None,
            ratings: vec![],
            rating_for: None,
            trailer: None,
            handed: None,
            capture_trailer: false,
            capture_open: false,
            capture_opened: Cell::new(false),
            arriving: Tween::fixed(1.0),
        }
    }
    /// Before the films change from none to `count`.
    fn arrive(&mut self, count: usize) {
        if self.films.is_empty() && count > 0 && !self.pinned {
            self.arriving = Tween::fixed(0.0);
            self.arriving
                .retarget(1.0, DURATION_DELIBERATE, Some(EASE_ENTER), Instant::now());
        }
    }
    /// Replace the films, keeping one focus handle per card.
    pub fn set_films(&mut self, films: Arc<[FilmDetails]>, cx: &mut App) {
        self.arrive(films.len());
        self.cards.resize_with(films.len(), || cx.focus_handle());
        self.films = films;
        self.sections = Arc::from([]);
        self.notes = Arc::from([]);
    }
    /// The cards lifted or settling back.
    fn lifted(&self) -> impl Iterator<Item = usize> {
        let open = match self.preview {
            Preview::Open { index, .. } if !self.pinned => Some(index),
            _ => None,
        };
        open.into_iter().chain(self.fading.map(|(index, _)| index))
    }
    /// Whether a card is lifted, or settling back, whose place `films` gives to another film.
    pub fn lifted_moves(&self, films: &[FilmDetails]) -> bool {
        let id = |films: &[FilmDetails], index: usize| films.get(index).map(|f| f.id.clone());
        self.lifted()
            .any(|index| id(&self.films, index) != id(films, index))
    }
    /// Replace the films with a list that may put new ones between them: keyboard focus stays
    /// with its film, and a pointer resting on a card that now shows another starts over.
    pub fn grow(&mut self, films: Arc<[FilmDetails]>, cx: &mut App) {
        self.grow_sections(films, Arc::from([]), cx);
    }
    /// Whether a lifted card would move if `films` under `sections` replaced these.
    pub fn sections_move_lifted(&self, films: &[FilmDetails], sections: &[Section]) -> bool {
        self.lifted_moves(films) || (*self.sections != *sections && self.lifted().next().is_some())
    }
    /// [`FilmGrid::grow`] with the films under headings, which count them in order.
    pub fn grow_sections(
        &mut self,
        films: Arc<[FilmDetails]>,
        sections: Arc<[Section]>,
        cx: &mut App,
    ) {
        self.arrive(films.len());
        let old = self.films.iter().map(|film| film.id.as_str());
        self.cards = follow(
            keys(&self.sections, old).zip(std::mem::take(&mut self.cards)),
            keys(&sections, former_ids(&self.films, &films)),
            || cx.focus_handle(),
        );
        if let Preview::Dwelling { index, since } = &mut self.preview
            && self.films.get(*index).map(|film| &film.id) != films.get(*index).map(|film| &film.id)
        {
            *since = Instant::now();
        }
        self.films = films;
        self.sections = sections;
        self.notes = Arc::from([]);
    }
    /// No card is lifted or about to be.
    pub fn resting(&self) -> bool {
        matches!(self.preview, Preview::Closed) && self.fading.is_none()
    }
    /// The card to keep in place when films land around it: a lifted one, or else the one that
    /// has keyboard focus.
    pub fn held(&self, window: &Window) -> Option<usize> {
        self.lifted()
            .next()
            .or_else(|| self.cards.iter().position(|card| card.is_focused(window)))
    }
    /// Replace the films with a note over each title.
    pub fn set_films_with_notes(
        &mut self,
        films: Arc<[FilmDetails]>,
        notes: Arc<[Option<String>]>,
        cx: &mut App,
    ) {
        self.set_films(films, cx);
        self.notes = notes;
    }
    fn note(&self, index: usize) -> Option<&str> {
        self.notes.get(index).and_then(Option::as_deref)
    }
    pub fn focus(&self, index: usize) -> Option<&FocusHandle> {
        self.cards.get(index)
    }
    pub fn len(&self) -> usize {
        self.cards.len()
    }
    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }
    /// Top of card `index`'s row, relative to the grid's top edge.
    pub fn row_top(index: usize, col: Column) -> f32 {
        let grid = Grid::fit(col);
        (index / grid.columns) as f32 * grid.stride()
    }
    /// Like [`FilmGrid::row_top`], under this grid's headings.
    pub fn card_top(&self, index: usize, col: Column) -> f32 {
        self.layout(Grid::fit(col)).place(index).1
    }
    fn layout(&self, grid: Grid) -> Layout {
        Layout::new(&self.sections, self.films.len(), grid)
    }
    /// The pointer entered or left card `index`. Entering starts the dwell; leaving a card only
    /// cancels its own dwell, since an open preview covers the card and closes on its own leave.
    pub fn hover(&mut self, index: usize, over: bool) {
        if self.pinned {
            return;
        }
        self.preview = self.preview.hover(index, over, Instant::now());
    }
    fn leave_preview(&mut self, index: usize) {
        if self.pinned {
            return;
        }
        if let Preview::Open {
            index: open,
            mut tween,
        } = self.preview
            && open == index
        {
            tween.retarget(0.0, DURATION_STANDARD, Some(EASE_EDITORIAL), Instant::now());
            self.fading = Some((index, tween));
        }
        self.preview = self.preview.leave(index);
    }
    /// Frames are needed while a dwell counts down or a preview opens or settles.
    pub fn moving(&self, reduced: bool) -> bool {
        let now = Instant::now();
        let fading = self
            .fading
            .is_some_and(|(_, tween)| tween.moving(now, reduced));
        let trailer = self
            .trailer
            .as_ref()
            .is_some_and(|(_, trailer)| trailer.moving(reduced));
        let (dwell, open) = match self.preview {
            Preview::Closed => (false, false),
            Preview::Dwelling { .. } => (true, false),
            Preview::Open { tween, .. } => (false, tween.moving(now, reduced)),
        };
        fading || trailer || dwell || open || self.arriving.moving(now, reduced)
    }
    /// Whether a card's trailer is playing, which needs redraws at its own rate.
    pub fn trailer_playing(&self) -> bool {
        self.trailer
            .as_ref()
            .is_some_and(|(_, trailer)| trailer.playing())
    }
    /// Render the rows that intersect the viewport. `offset` is the grid's top edge relative to
    /// the viewport's; `skeletons` draws placeholder tiles while there are no films yet.
    #[allow(clippy::too_many_arguments)]
    pub fn render_rows<V: GridHost>(
        &mut self,
        offset: f32,
        skeletons: bool,
        view: ViewSettings,
        images: &Entity<ImageCache>,
        services: Option<&Arc<Services>>,
        window: &Window,
        cx: &mut Context<V>,
    ) -> Div {
        let grid = Grid::fit(view.column());
        let count = if skeletons && self.films.is_empty() {
            SKELETONS
        } else {
            self.films.len()
        };
        let layout = Layout::new(&self.sections, count, grid);
        // A row or two past each edge, so one is ready before it scrolls in.
        let near = -offset - 2.0 * grid.stride()..view.height - offset + 2.0 * grid.stride();
        let films = self.films.clone();
        let arriving = self.arriving.value(Instant::now(), view.reduced);
        let notes = self.notes.clone();
        let origin = self.origin.clone();
        let mut result = div()
            .relative()
            .w(px(grid.total_width()))
            .h(px(layout.height))
            .child(
                gpui::canvas(
                    move |bounds, _, _| origin.set(bounds.origin),
                    |_, _, _, _| {},
                )
                .absolute()
                .size(px(0.0)),
            );
        for (section, top) in self.sections.iter().zip(&layout.heads) {
            result = result.child(
                div().absolute().top(px(*top)).left_0().w_full().child(
                    section_header::section(
                        browse_title(&section.title),
                        Some(titles(section.films).into()),
                    )
                    .mt_0(),
                ),
            );
        }
        let rows = || layout.rows.iter().filter(|(top, _)| near.contains(top));
        for (top, cards) in rows() {
            let y = offset + top;
            let visible = view.active && y + grid.height() > 0.0 && y < view.height;
            let mut tiles = div()
                .absolute()
                .top(px(*top))
                .left_0()
                .w_full()
                .h(px(grid.height()))
                .flex()
                .card_gap();
            for index in cards.clone() {
                let film = films.get(index);
                let (image, poster, unavailable) = film.map_or((None, false, false), |film| {
                    artwork(
                        images,
                        services,
                        film,
                        (grid.width, grid.height()),
                        visible,
                        window,
                        cx,
                    )
                });
                if visible && let Some(film) = film {
                    crate::missing_credits::want(film, services, window, cx);
                    let after = &films[index + 1..];
                    let after = &after[..after.len().min(SHARED_BATCH - 1)];
                    crate::ratings::want(film, after, services, cx);
                }
                tiles = tiles.child(film_card::render(
                    CardProps {
                        films: &films,
                        image,
                        poster,
                        unavailable,
                        focus: self.cards.get(index).unwrap_or(&self.spare),
                        note: notes.get(index).and_then(Option::as_deref),
                        caption: film.map_or(1.0, |film| {
                            crate::zoom::caption_opacity(self.quiet.as_ref(), &film.id) * arriving
                        }),
                        trailer: film.and_then(|film| {
                            crate::trailer_preview::Handoff::landed(
                                self.quiet.as_ref(),
                                &film.id,
                                (grid.width, grid.height()),
                                window,
                                cx,
                            )
                        }),
                        index,
                    },
                    grid,
                    view,
                    window,
                    cx,
                ));
            }
            result = result.child(tiles);
        }
        let now = Instant::now();
        self.preview = self.preview.tick(now);
        if self
            .fading
            .is_some_and(|(_, tween)| !tween.moving(now, view.reduced))
        {
            self.fading = None;
        }
        self.sync_trailer(grid, view, services, now, window, cx);
        let open = match self.preview {
            Preview::Open { index, tween } => Some((index, tween, true)),
            _ => None,
        };
        for (index, tween, live) in self
            .fading
            .map(|(i, t)| (i, t, false))
            .into_iter()
            .chain(open)
        {
            if let Some(film) = films.get(index)
                && rows().any(|(_, cards)| cards.contains(&index))
            {
                let lift = tween.value(now, view.reduced);
                result = result.child(self.preview(
                    film, index, lift, live, grid, view, images, services, window, cx,
                ));
            }
        }
        result
    }

    /// Starts the trailer once the pointer has rested `WARM`, stops it when the card is left,
    /// and lets its last frame go once the card has settled back.
    fn sync_trailer<V: GridHost>(
        &mut self,
        grid: Grid,
        view: ViewSettings,
        services: Option<&Arc<Services>>,
        now: Instant,
        window: &Window,
        cx: &mut Context<V>,
    ) {
        // The trailer starts while the pointer rests, before the card lifts, so its lookup and
        // first frame are under way by the time the lift is; a pointer passing over starts none.
        let wanted = match self.preview {
            Preview::Open { index, .. } => Some(index),
            Preview::Dwelling { index, since } if now.duration_since(since) >= WARM => Some(index),
            _ => None,
        };
        if self.handed != wanted {
            self.handed = None;
        }
        let settling = self.fading.map(|(index, _)| index);
        if let Some((card, trailer)) = &mut self.trailer {
            let card = *card;
            let here = wanted == Some(card);
            if !here {
                trailer.stop();
            }
            if ((!here && settling != Some(card)) || !view.active)
                && let Some((_, trailer)) = self.trailer.take()
            {
                trailer.release(window);
            }
        }
        // Captures pin a preview and need still frames, unless one asks for the trailer; reduced
        // motion never autoplays video.
        if self.trailer.is_none()
            && (!self.pinned || self.capture_trailer)
            && view.active
            && !view.reduced
            && let Some(index) = wanted
            && self.handed != Some(index)
            && let (Some(services), Some(film)) = (services, self.films.get(index))
            && (self.capture_trailer || services.performance.decision().trailers)
        {
            let full = grid.width * (1.0 + LIFT);
            self.trailer = Some((
                index,
                TrailerPreview::start(
                    film.kind,
                    &film.id,
                    (full, full * TILE_RATIO),
                    services,
                    window,
                    cx,
                    |host: &mut V| {
                        host.film_grid()
                            .trailer
                            .as_mut()
                            .map(|(_, trailer)| trailer)
                    },
                ),
            ));
        }
        if let Some((_, trailer)) = &mut self.trailer {
            trailer.advance(window);
        }
    }

    /// The playing trailer of card `index`, taken to go on with its film page.
    fn hand_off(&mut self, index: usize) -> Option<TrailerPreview> {
        match &self.trailer {
            Some((card, trailer)) if *card == index && trailer.playing() => {
                self.handed = Some(index);
                self.trailer.take().map(|(_, trailer)| trailer)
            }
            _ => None,
        }
    }

    /// The opened card: artwork lifted over its neighbours, then Watch, synopsis and facts.
    #[allow(clippy::too_many_arguments)]
    fn preview<V: GridHost>(
        &self,
        film: &FilmDetails,
        index: usize,
        lift: f32,
        live: bool,
        grid: Grid,
        view: ViewSettings,
        images: &Entity<ImageCache>,
        services: Option<&Arc<Services>>,
        window: &Window,
        cx: &mut Context<V>,
    ) -> gpui::Stateful<Div> {
        let theme = view.theme;
        let width = grid.width * (1.0 + LIFT * lift);
        let height = width * TILE_RATIO;
        let (column, top) = self.layout(grid).place(index);
        let left = column as f32 * grid.pitch();
        let x = left - (width - grid.width) / 2.0;
        // The artwork grows upward so its bottom stays on the row's baseline, like the tiles beside it.
        let y = top - (height - grid.height());
        // Details are laid out once at the open size and pinned there, so the synopsis never
        // rewraps or slides while the card grows; artwork is requested at that size for the same reason.
        let full = grid.width * (1.0 + LIFT);
        let (image, poster, _) = artwork(
            images,
            services,
            film,
            (full, full * TILE_RATIO),
            true,
            window,
            cx,
        );

        let mut art = div()
            .id(("film-preview-art", index))
            .relative()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .bg(theme.surface)
            .cursor_pointer();
        if let Some(image) = &image {
            art = art.child(crate::hero::cover(
                image.image.clone(),
                (width, height),
                poster,
                1.0,
            ));
        }
        art = art.children(
            self.trailer
                .as_ref()
                .filter(|(card, trailer)| *card == index && trailer.film() == film.id)
                .map(|(_, trailer)| trailer)
                .and_then(|trailer| trailer.layer((width, height), lift, view.reduced)),
        );
        let open = film.clone();
        let origin = self.origin.clone();
        let note = self.note(index).map(str::to_owned);
        let rest = point(px(left), px(top));
        let art = art.child(card_face(
            film,
            self.note(index),
            lift,
            crate::zoom::caption_opacity(self.quiet.as_ref(), &film.id),
            view.reduced,
            theme,
        ));
        let choose = Rc::new(
            move |host: &mut V, window: &mut Window, cx: &mut Context<V>| {
                // A playing trailer goes on: through the zoom and into the page's banner.
                if let Some(trailer) = host.film_grid().hand_off(index) {
                    Handoff::give(trailer, window, cx);
                }
                let Some(image) = &image else {
                    return host.open_film(open.clone(), window, cx);
                };
                let card = CardArt {
                    film: open.clone(),
                    image: image.image.clone(),
                    poster,
                    bounds: Bounds::new(
                        origin.get() + point(px(x), px(y)),
                        size(px(width), px(height)),
                    ),
                    rest: Bounds::new(origin.get() + rest, size(px(grid.width), px(grid.height()))),
                    lift,
                    note: note.clone(),
                };
                host.film_grid().leave_preview(index);
                host.zoom_film(open.clone(), card, window, cx)
            },
        );
        // A capture that asks opens the card the way a click does, once its trailer shows.
        if self.capture_open
            && !self.capture_opened.get()
            && self
                .trailer
                .as_ref()
                .is_some_and(|(card, trailer)| *card == index && trailer.shown())
        {
            self.capture_opened.set(true);
            let choose = choose.clone();
            cx.defer_in(window, move |host, window, cx| choose(host, window, cx));
        }
        let open_from_details = choose.clone();
        let art =
            art.on_click(cx.listener(move |host: &mut V, _, window, cx| choose(host, window, cx)));
        // A link takes its own click, so the ticket around it doesn't open the film as well.
        let link = |route: Route, text: gpui::Stateful<Div>| {
            text.on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |host: &mut V, _, window, cx| {
                    cx.stop_propagation();
                    host.film_grid().leave_preview(index);
                    host.follow(route.clone(), window, cx);
                }))
        };

        let play = film.clone();
        // Fields over the perforation, then the stub: Watch where a ticket has its code, and the
        // synopsis as the fine print beside it.
        let details = div()
            .id(("film-preview-details", index))
            .cursor_pointer()
            .on_click(
                cx.listener(move |host: &mut V, _, window, cx| open_from_details(host, window, cx)),
            )
            .w(px(full))
            // design-system: centres the wider ticket on the card it grows from
            .ml(px(-(full - width) / 2.0))
            .px(px(INSET))
            .flex()
            .flex_col()
            .opacity(lift)
            // Fade only a rating that arrived while this preview was open.
            .child(ticket::fields(
                film,
                &self.ratings,
                view.reduced || !self.rating_for.is_some_and(|(_, late)| late),
                theme,
                &link,
            ))
            .child(
                div()
                    .pt(space::XL)
                    // design-system: clears the stub's wavy edge, which deepens with the width
                    .pb(px(INSET + full * WAVE_DEPTH))
                    .flex()
                    .items_start()
                    .gap(space::LG)
                    .child(
                        div().flex_shrink_0().child(
                            Button::primary(("preview-watch", index), "Watch")
                                .leading(Icon::Play)
                                .compact()
                                .aria_label(format!("Watch {}", film.name))
                                .focus(&self.watch, view.keyboard)
                                .on_click(cx.listener(move |host: &mut V, _, window, cx| {
                                    cx.stop_propagation();
                                    host.play_film(play.clone(), window, cx)
                                })),
                        ),
                    )
                    .children(ticket::fine_print(film, theme)),
            );

        div()
            .id((
                if live {
                    "film-preview"
                } else {
                    "film-preview-fading"
                },
                index,
            ))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .overflow_hidden()
            .shadow(crate::theme::elevation::preview_shadow(lift))
            .when(live, |preview| {
                // Clicks stop here so the cards beneath stay quiet; the wheel still scrolls the page.
                preview.block_mouse_except_scroll().on_hover(cx.listener(
                    move |host: &mut V, over: &bool, _, cx| {
                        if !*over {
                            host.film_grid().leave_preview(index);
                            cx.notify();
                        }
                    },
                ))
            })
            .child(
                art.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_b_0()
                        .border_color(theme.image_outline),
                ),
            )
            .child(stub(height, ticket::fields_height(film), theme, lift))
            .child(details)
    }
}

/// The tile's own scrim, then, as the card lifts, the artwork melts into the details panel like a
/// ticket stub: a long soft darkening and a short run to solid surface.
pub fn card_face(
    film: &FilmDetails,
    note: Option<&str>,
    lift: f32,
    caption: f32,
    reduced: bool,
    theme: Theme,
) -> Div {
    let fade = |share: f32, alpha: f32| {
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            .h(relative(share))
            .bg(linear_gradient(
                180.0,
                linear_color_stop(theme.surface.opacity(0.0), 0.0),
                linear_color_stop(theme.surface.opacity(alpha * lift), 1.0),
            ))
    };
    let scrim = theme.scrim.opacity(0.58);
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .h(relative(0.46))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(scrim.opacity(0.0), 0.0),
                    linear_color_stop(scrim, 1.0),
                )),
        )
        .child(fade(0.75, 0.8))
        .child(fade(0.3, 1.0))
        // The ticket's fields below repeat the director and year, so the lifted card drops them.
        .child(film_card::caption(film, note, 1.0 - lift, reduced, theme).opacity(caption))
}

/// Ticket proportions measured from A24's AAA24 tickets, as fractions of the card's width.
/// Notch radius: a semicircle bitten out of each side at the perforation, and a quarter of the
/// same circle out of each bottom corner.
const NOTCH: f32 = 0.03;
/// Depth of each bite along the bottom edge.
const WAVE_DEPTH: f32 = 0.011;
/// Bites along the bottom edge, between the corner notches, each centred in an equal share of it.
const BITES: usize = 20;
/// Share of each pitch a bite spans; the rest is flat land.
const BITE_CHORD: f32 = 0.78;

/// Left and right inset of the details, matching the title's on the artwork above.
const INSET: f32 = space::px(space::LG);

/// The details panel drawn as a ticket stub under the artwork: side notches on a dashed
/// perforation, bottom corners notched to the same radius, and a bitten bottom edge between them,
/// filled with surface and outlined like the tiles.
/// It spans the card's current width, so the shape grows with the lift while the text holds still.
fn stub(top: f32, line: f32, theme: Theme, lift: f32) -> impl IntoElement {
    let fill = theme.surface.opacity(lift);
    let outline = theme.image_outline.opacity(lift);
    let dash = theme.ink_muted.opacity(0.35 * lift);
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let (notch, depth) = (w * NOTCH, w * WAVE_DEPTH);
            // Down the left side, along the bottom, up the right; every notch curves into the
            // panel. `e` insets the path so a 1 px stroke lands inside the card's clip.
            let edge = |path: &mut PathBuilder, e: f32| {
                let (left, right, bottom) = (e, w - e, h - e);
                let arc = |path: &mut PathBuilder, to: Point<Pixels>| {
                    path.arc_to(point(px(notch), px(notch)), px(0.0), false, true, to);
                };
                // Semicircles centred on the perforation's ends.
                path.line_to(at(left, line - notch));
                arc(path, at(left, line + notch));
                // Quarter circles centred on the bottom corners: the side notch, halved.
                path.line_to(at(left, bottom - notch));
                arc(path, at(left + notch, bottom));
                // Round bites cut up into the straight edge between the corners, with flat land
                // around each. Each is a shallow arc of a circle whose centre sits below.
                let (from, to) = (left + notch, right - notch);
                let pitch = (to - from) / BITES as f32;
                let half = pitch * BITE_CHORD / 2.0;
                let r = (half * half + depth * depth) / (2.0 * depth);
                for i in 0..BITES {
                    let x = from + (i as f32 + 0.5) * pitch;
                    path.line_to(at(x - half, bottom));
                    path.arc_to(
                        point(px(r), px(r)),
                        px(0.0),
                        false,
                        true,
                        at(x + half, bottom),
                    );
                }
                path.line_to(at(right - notch, bottom));
                arc(path, at(right, bottom - notch));
                path.line_to(at(right, line + notch));
                arc(path, at(right, line - notch));
                path.line_to(at(right, 0.0));
            };
            let mut body = PathBuilder::fill();
            body.move_to(at(0.0, 0.0));
            edge(&mut body, 0.0);
            body.close();
            let mut rim = PathBuilder::stroke(px(1.0));
            rim.move_to(at(0.5, 0.0));
            edge(&mut rim, 0.5);
            let mut perforation = PathBuilder::stroke(px(1.0)).dash_array(&[px(4.0), px(4.0)]);
            perforation.move_to(at(notch + 8.0, line));
            perforation.line_to(at(w - notch - 8.0, line));
            for (path, color) in [(body, fill), (rim, outline), (perforation, dash)] {
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .absolute()
    .top(px(top))
    .left_0()
    .right_0()
    .bottom_0()
}

/// What each of `new` had in `old`, by key, or a `fresh` one.
fn follow<K: Eq + std::hash::Hash, T>(
    old: impl Iterator<Item = (K, T)>,
    new: impl Iterator<Item = K>,
    fresh: impl Fn() -> T,
) -> Vec<T> {
    let mut old = old.collect::<HashMap<_, _>>();
    new.map(|key| old.remove(&key).unwrap_or_else(&fresh))
        .collect()
}

/// The id each of `new` had in `old`: its own, or that of the same film listed under another
/// source's id before.
pub(crate) fn former_ids<'a>(
    old: &'a [FilmDetails],
    new: &'a [FilmDetails],
) -> impl Iterator<Item = &'a str> {
    let ids = |films: &'a [FilmDetails]| films.iter().map(|f| f.id.as_str()).collect();
    let (had, kept): (HashSet<&str>, HashSet<&str>) = (ids(old), ids(new));
    let renamed = old
        .iter()
        .filter(|film| !kept.contains(film.id.as_str()))
        .map(|film| ((film.kind, film.name.as_str()), film.id.as_str()))
        .collect::<HashMap<_, _>>();
    new.iter().map(move |film| {
        let id = film.id.as_str();
        if had.contains(id) {
            return id;
        }
        *renamed.get(&(film.kind, film.name.as_str())).unwrap_or(&id)
    })
}

/// How many rows the film at `anchor` moves down when `new` replaces `old`, which is how far to
/// scroll for it to stay where it is on screen.
pub fn rows_moved(
    old: &[FilmDetails],
    new: &[FilmDetails],
    anchor: usize,
    columns: usize,
) -> Option<isize> {
    let id = &old.get(anchor)?.id;
    let now = new.iter().position(|film| film.id == *id)?;
    Some((now / columns) as isize - (anchor / columns) as isize)
}

/// Pick a film's backdrop, TMDB's before its addon's, falling back to its poster, and request
/// it when `visible`.
/// Returns the image, whether it is the poster, and whether no artwork exists.
pub fn artwork(
    images: &Entity<ImageCache>,
    services: Option<&Arc<Services>>,
    film: &FilmDetails,
    bounds: (f32, f32),
    visible: bool,
    window: &Window,
    cx: &mut App,
) -> (Option<CachedImage>, bool, bool) {
    let Some(services) = services else {
        return (None, false, true);
    };
    let art = match artwork::lookup((film.kind, &film.id), visible, Some(services), cx) {
        Lookup::Pending => return (None, false, false),
        Lookup::Settled(art) => art,
    };
    for (url, poster) in artwork::stills(art.as_deref(), [Some(film)]) {
        if !visible {
            return (
                images.update(cx, |images, _| {
                    images.cached(url.as_str(), bounds, window.scale_factor())
                }),
                poster,
                false,
            );
        }
        if images.update(cx, |images, _| {
            images.failed(url.as_str(), bounds, window.scale_factor())
        }) {
            continue;
        }
        return (
            images.update(cx, |images, cx| {
                images.request(url.as_str(), bounds, services, window, cx)
            }),
            poster,
            false,
        );
    }
    (None, false, true)
}

/// Scroll the least distance that shows the band `y..y + height` of the scroll content.
pub fn reveal(scroll: &ScrollHandle, y: f32, height: f32, viewport: f32) {
    let top = -f32::from(scroll.offset().y);
    if y < top {
        scroll.set_offset(point(px(0.0), px(-y)));
    } else if y + height > top + viewport {
        scroll.set_offset(point(px(0.0), px(-(y + height - viewport))));
    }
}

/// A spinner in a section's bottom padding while the next page loads. Put it first in the section,
/// which must be `relative`, so a card preview hanging below the last row paints over it.
pub fn loading_more(view: ViewSettings) -> gpui::Stateful<Div> {
    use gpui::AnimationExt as _;
    let spinner = gpui::svg()
        .path("loader-2.svg")
        .size(px(20.0))
        .text_color(view.theme.ink_muted);
    div()
        .id("loading-more")
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(112.0))
        .flex()
        .items_center()
        .justify_center()
        .role(gpui::Role::ProgressIndicator)
        .aria_label("Loading more films")
        .child(if view.reduced {
            spinner.into_any_element()
        } else {
            spinner
                .with_animation(
                    "loading-more",
                    gpui::Animation::new(Duration::from_secs(1)).repeat(),
                    |icon, delta| {
                        icon.with_transformation(gpui::Transformation::rotate(gpui::radians(
                            delta * std::f32::consts::TAU,
                        )))
                    },
                )
                .into_any_element()
        })
}

/// The page has scrolled to within a screen of its end, so the next page of films should load
/// now and be there before the reader gets to it.
pub fn near_end(scroll: &gpui::ScrollHandle, height: f32) -> bool {
    left_to_scroll(scroll.offset().y.into(), scroll.max_offset().y.into()) < height
}

fn left_to_scroll(offset: f32, max: f32) -> f32 {
    (max + offset).max(0.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn what_is_left_to_scroll() {
        assert_eq!(super::left_to_scroll(0.0, 3000.0), 3000.0);
        assert_eq!(super::left_to_scroll(-2500.0, 3000.0), 500.0);
        assert_eq!(
            super::left_to_scroll(-3100.0, 3000.0),
            0.0,
            "an overshoot is the end"
        );
        assert_eq!(
            super::left_to_scroll(0.0, 0.0),
            0.0,
            "a page that fits is at its end"
        );
    }

    use super::*;

    #[test]
    fn preview_opens_after_resting_on_a_card() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);

        let resting = Preview::Closed.hover(2, true, start);
        assert_eq!(resting.open(), None);
        assert_eq!(resting.tick(ms(499)).open(), None);
        assert_eq!(resting.tick(ms(500)).open(), Some(2));

        let moved_on = resting.hover(3, true, ms(10));
        assert_eq!(moved_on.tick(ms(500)).open(), None);
        assert_eq!(moved_on.tick(ms(510)).open(), Some(3));

        let open = resting.tick(ms(500));
        assert_eq!(
            open.hover(2, false, ms(600)).open(),
            Some(2),
            "card under preview"
        );
        assert_eq!(open.hover(2, true, ms(700)).open(), Some(2));
        assert_eq!(open.leave(3).open(), Some(2));
        assert_eq!(open.leave(2).open(), None);
    }

    #[test]
    fn a_card_keeps_its_focus_when_films_land_before_it() {
        let old = [("a", 1), ("b", 2), ("c", 3)];
        let kept = follow(old.into_iter(), ["x", "a", "y", "c"].into_iter(), || 0);
        assert_eq!(kept, [0, 1, 0, 3]);
    }

    #[test]
    fn the_page_scrolls_by_the_rows_added_above() {
        let films = |ids: &[&str]| {
            let film = crate::fixtures::films().remove(0);
            ids.iter()
                .map(|id| FilmDetails {
                    id: (*id).into(),
                    ..film.clone()
                })
                .collect::<Vec<_>>()
        };
        let old = films(&["a", "b", "c", "d"]);
        let new = films(&["v", "w", "x", "a", "y", "b", "c", "d"]);
        assert_eq!(rows_moved(&old, &new, 0, 2), Some(1), "row 0 to row 1");
        assert_eq!(rows_moved(&old, &new, 3, 2), Some(2), "row 1 to row 3");
        assert_eq!(rows_moved(&old, &old, 3, 2), Some(0));
        assert_eq!(rows_moved(&old, &films(&["b"]), 0, 2), None, "gone");
        assert_eq!(rows_moved(&[], &new, 0, 2), None);
    }
}
