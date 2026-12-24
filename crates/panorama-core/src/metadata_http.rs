//! What the clients of the film databases (TMDB, MDBList, MUBI, Wikidata) share.

use std::time::Duration;

use crate::net::Class;

/// One database's HTTPS client, whose requests wait their turn as `class`. It sends no
/// referrer and follows no redirect, so a key in an address stays with its host.
#[derive(Clone)]
pub(crate) struct MetadataClient {
    pub http: reqwest::Client,
    pub class: Class,
}

impl MetadataClient {
    /// `configure` adds what only this database needs, such as a user agent.
    pub fn new(
        timeout: Duration,
        configure: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
    ) -> reqwest::Result<Self> {
        let builder = crate::http::builder()
            .https_only(true)
            .referer(false)
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none());
        Ok(Self {
            http: configure(builder).build()?,
            class: Class::default(),
        })
    }

    /// The same client, whose requests wait their turn as `class`.
    pub fn at(&self, class: Class) -> Self {
        Self {
            class,
            ..self.clone()
        }
    }
}
