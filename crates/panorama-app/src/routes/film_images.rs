use super::*;
use crate::artwork::{self, Lookup};

impl Film {
    pub(super) fn image(
        &self,
        url: &url::Url,
        bounds: (f32, f32),
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Option<CachedImage>, bool) {
        if !view.active {
            return (None, false);
        }
        let failed = self.images.update(cx, |images, _| {
            images.failed(url.as_str(), bounds, window.scale_factor())
        });
        if failed {
            return (None, true);
        }
        let image = self.state.read(cx).services.clone().and_then(|services| {
            self.images.update(cx, |images, cx| {
                images.request(url.as_str(), bounds, &services, window, cx)
            })
        });
        (image, false)
    }
    /// A title's or an award's logo, and whether it failed.
    pub(super) fn logo(
        &self,
        url: &url::Url,
        bounds: (f32, f32),
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Option<CachedImage>, bool) {
        if !view.active {
            return (None, false);
        }
        let services = self.state.read(cx).services.clone();
        self.images.update(cx, |images, cx| {
            images.request_logo(url.as_str(), bounds, services.as_ref(), window, cx)
        })
    }
    /// The card's artwork comes before the details', so the banner never changes under the page,
    /// whatever the details bring.
    pub(super) fn stills(&self) -> impl Iterator<Item = (&url::Url, bool)> {
        artwork::stills(
            self.art.as_ref().and_then(|art| art.as_deref()),
            [self.card.as_ref(), self.metadata.as_ref()],
        )
    }
    /// The backdrop (or poster fallback), and whether it is the poster.
    pub(super) fn artwork(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Option<CachedImage>, bool) {
        if self.art.is_none() {
            let services = self.state.read(cx).services.clone();
            let film = (self.kind, self.id.as_str());
            match artwork::lookup(film, view.active, services.as_ref(), cx) {
                Lookup::Pending => return (None, false),
                Lookup::Settled(art) => self.art = Some(art),
            }
        }
        for (url, poster) in self.stills() {
            let (image, failed) = self.image(url, (view.width, view.height), view, window, cx);
            if !failed {
                return (image, poster);
            }
        }
        (None, false)
    }
    /// Whether any of the page's stills hasn't failed.
    pub(super) fn stills_left(
        &self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (bounds, scale) = ((view.width, view.height), window.scale_factor());
        self.images.update(cx, |images, _| {
            self.stills()
                .any(|(url, _)| !images.failed(url.as_str(), bounds, scale))
        })
    }
    /// The whole still across the top of `bounds`, its blurred reflection filling the rest.
    pub(super) fn fading(
        &self,
        url: &url::Url,
        bounds: (f32, f32),
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<CachedImage> {
        let services = self
            .state
            .read(cx)
            .services
            .clone()
            .filter(|_| view.active)?;
        self.images.update(cx, |images, cx| {
            images.request_fading(url.as_str(), bounds, &services, window, cx)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_banner_outlives_the_details() {
        let url = |path: &str| url::Url::parse(&format!("https://example.com/{path}")).unwrap();
        let mut card = crate::fixtures::films().remove(0);
        card.background = Some(url("card"));
        card.poster = Some(url("card-poster"));
        let mut details = card.clone();
        details.background = Some(url("details"));
        details.poster = Some(url("details-poster"));
        fn order(card: Option<&FilmDetails>, details: Option<&FilmDetails>) -> Vec<(String, bool)> {
            artwork::stills(None, [card, details])
                .map(|(url, poster)| (url.path().to_owned(), poster))
                .collect()
        }
        assert_eq!(
            order(Some(&card), Some(&details))[0],
            ("/card".into(), false)
        );
        assert_eq!(order(None, Some(&details))[0], ("/details".into(), false));
        card.background = None;
        assert_eq!(
            order(Some(&card), Some(&details))[0],
            ("/details".into(), false)
        );
        details.background = None;
        assert_eq!(
            order(Some(&card), Some(&details))[0],
            ("/card-poster".into(), true)
        );
        let tmdb = panorama_core::tmdb::Artwork {
            backdrop: None,
            poster: Some(url("tmdb-poster")),
            ..Default::default()
        };
        card.background = Some(url("card"));
        let order: Vec<_> = artwork::stills(Some(&tmdb), [Some(&card)])
            .map(|(url, _)| url.path())
            .collect();
        assert_eq!(order, ["/card", "/tmdb-poster", "/card-poster"]);
    }
}
