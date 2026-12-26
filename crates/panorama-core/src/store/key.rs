use std::fmt;

use super::StoreError;

/// Maximum UTF-8 byte length of a general key component; movie IDs allow 800.
pub const MAX_COMPONENT_BYTES: usize = 512;

/// The persistence policy associated with a key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyClass {
    /// Saved Stremio core state, removed on sign-out.
    Core,
    /// Catalogs and film details, subject to pruning and sign-out.
    Cache,
    /// Preferences, retained across sign-out.
    Pref,
}

/// A validated, namespaced identifier. Pass addon IDs, never transport URLs.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Key(String);

impl Key {
    /// Identifies a saved core bucket, including its own `schema_version` bucket.
    pub fn core(bucket: &str) -> Result<Self, StoreError> {
        Self::single("core", bucket)
    }

    /// Identifies a catalog by addon ID and catalog ID; embedded `|` is rejected.
    pub fn catalog(addon_id: &str, catalog_id: &str) -> Result<Self, StoreError> {
        validate(addon_id)?;
        validate(catalog_id)?;
        if addon_id.contains('|') || catalog_id.contains('|') {
            return Err(StoreError::InvalidKey {
                reason: "catalog components cannot contain |",
            });
        }
        Ok(Self(format!("catalog:{addon_id}|{catalog_id}")))
    }

    /// Like [`Key::catalog`] for a catalog of the given addon type. Movie catalogs keep the
    /// untyped form so existing caches stay valid; other types get a segment of their own.
    pub fn typed_catalog(addon_id: &str, kind: &str, catalog_id: &str) -> Result<Self, StoreError> {
        let Self(key) = Self::catalog(addon_id, catalog_id)?;
        if kind == "movie" {
            return Ok(Self(key));
        }
        Ok(Self(format!("catalog:{addon_id}|{kind}|{catalog_id}")))
    }

    /// Identifies a catalog's first page for one genre, beside its whole list and under the same
    /// addon prefix, so removing the addon removes it too. `genre1` is the format.
    pub fn genre_catalog(
        addon_id: &str,
        kind: &str,
        catalog_id: &str,
        genre: &str,
    ) -> Result<Self, StoreError> {
        Self::catalog(addon_id, catalog_id)?;
        validate(genre)?;
        if genre.contains('|') {
            return Err(StoreError::InvalidKey {
                reason: "catalog components cannot contain |",
            });
        }
        Ok(Self(format!(
            "catalog:{addon_id}|genre1|{kind}|{catalog_id}|{genre}"
        )))
    }

    /// Identifies cached film details; supports 200 Unicode characters (800 bytes). The `|`
    /// separates the per-film families under `meta:` and the `/` a show's from a film's, so a
    /// film id cannot carry either.
    pub fn meta(film_id: &str) -> Result<Self, StoreError> {
        if film_id.contains(['|', '/']) {
            return Err(StoreError::InvalidKey {
                reason: "film ID cannot contain | or /",
            });
        }
        if film_id.chars().count() <= 200 {
            validate_with_limit(film_id, 800, "film ID exceeds 800 bytes")?;
        } else {
            validate(film_id)?;
        }
        Ok(Self(format!("meta:{film_id}")))
    }

    /// Like [`Key::meta`] for a title of the given addon type: a film and a show can share an
    /// id. Movies keep the untyped form so existing caches stay valid. [`Key::meta`] refuses a
    /// `/` in a film id, so no movie's key can land on a show's.
    pub fn typed_meta(kind: &str, film_id: &str) -> Result<Self, StoreError> {
        let Self(key) = Self::meta(film_id)?;
        if kind == "movie" {
            return Ok(Self(key));
        }
        Ok(Self(format!("meta:{kind}/{film_id}")))
    }

    /// Identifies a film's cached awards; validated like [`Key::meta`]. It lives under `meta:`
    /// so the film-details cache policy (age, count and sign-out pruning) covers it without a
    /// schema change.
    pub fn awards(film_id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(film_id)?;
        Ok(Self(format!("meta:awards|{}", &meta["meta:".len()..])))
    }

    /// Identifies a title's cached original title, under `meta:` as [`Key::awards`] is. A film
    /// and a show can share a `tmdb:` id, so the addon type is part of it.
    pub fn original_title(kind: &str, film_id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(film_id)?;
        let id = &meta["meta:".len()..];
        // `foreign2` since entries carry the type; older ones may be the other title's.
        Ok(Self(format!("meta:foreign2|{kind}/{id}")))
    }

    /// Identifies a title's cached TMDB titles, under `meta:` as [`Key::awards`] is. A film
    /// and a show can share a `tmdb:` id, so the addon type is part of it.
    pub fn tmdb_titles(kind: &str, film_id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(film_id)?;
        let id = &meta["meta:".len()..];
        // `tmdb5` since entries carry the country; older ones would read as having none.
        Ok(Self(format!("meta:tmdb5|{kind}/{id}")))
    }

    /// Identifies a title's cached TMDB artwork, under `meta:` as [`Key::awards`] is. A film
    /// and a show can share a `tmdb:` id, so the addon type is part of it.
    pub fn tmdb_artwork(kind: &str, film_id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(film_id)?;
        let id = &meta["meta:".len()..];
        Ok(Self(format!("meta:tmdbart|{kind}/{id}")))
    }

    /// Identifies a title's cached ratings, under `meta:` as [`Key::awards`] is. A film
    /// and a show can share a `tmdb:` id, so the addon type is part of it.
    pub fn ratings(kind: &str, film_id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(film_id)?;
        let id = &meta["meta:".len()..];
        Ok(Self(format!("meta:ratings2|{kind}/{id}")))
    }

    /// Identifies a person's cached TMDB page by their folded name, under `meta:` as
    /// [`Key::awards`] is. `person2` since every credit is kept; older entries stop
    /// at eighty.
    pub fn tmdb_person(name: &str) -> Result<Self, StoreError> {
        let folded: String = crate::credits::fold_name(name).chars().take(100).collect();
        validate(&folded)?;
        Ok(Self(format!("meta:person2|{folded}")))
    }

    /// Identifies a series' cached TMDB episodes, under `meta:` so they age out with the cache.
    pub fn tmdb_episodes(film_id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(film_id)?;
        // `tmdbeps2` since episodes carry their runtime; older entries lack it.
        Ok(Self(format!("meta:tmdbeps2|{}", &meta["meta:".len()..])))
    }

    /// Identifies the source a film or episode last played from, under `meta:` so it ages out
    /// with the cache and goes on sign-out.
    pub fn last_source(video_id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(video_id)?;
        Ok(Self(format!("meta:source|{}", &meta["meta:".len()..])))
    }

    /// Identifies the audio and release a show was last watched with, under `meta:` as
    /// [`Key::last_source`] is. Only shows have one, so an id is enough.
    pub fn series_habits(show_id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(show_id)?;
        Ok(Self(format!("meta:habits|{}", &meta["meta:".len()..])))
    }

    /// Identifies the places a show's episodes were left at, under `meta:` as
    /// [`Key::last_source`] is.
    pub fn episode_resumes(show_id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(show_id)?;
        Ok(Self(format!("meta:resumes|{}", &meta["meta:".len()..])))
    }

    /// Identifies when a title's intro, recap and credits play, under `meta:` so it ages out with
    /// the cache. `id` says which service was asked and for what.
    pub fn skips(id: &str) -> Result<Self, StoreError> {
        let Self(meta) = Self::meta(id)?;
        // `skips1` is the format; a new one leaves the older entries to age out.
        Ok(Self(format!("meta:skips1|{}", &meta["meta:".len()..])))
    }

    /// Identifies a preference by name.
    pub fn pref(name: &str) -> Result<Self, StoreError> {
        Self::single("pref", name)
    }

    /// Returns the key's persistence policy.
    pub fn class(&self) -> KeyClass {
        if self.0.starts_with("core:") {
            KeyClass::Core
        } else if self.0.starts_with("pref:") {
            KeyClass::Pref
        } else {
            KeyClass::Cache
        }
    }

    /// Returns the validated storage key.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn single(namespace: &str, component: &str) -> Result<Self, StoreError> {
        validate(component)?;
        Ok(Self(format!("{namespace}:{component}")))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn validate(component: &str) -> Result<(), StoreError> {
    validate_with_limit(
        component,
        MAX_COMPONENT_BYTES,
        "component exceeds 512 bytes",
    )
}

fn validate_with_limit(
    component: &str,
    limit: usize,
    length_reason: &'static str,
) -> Result<(), StoreError> {
    let reason = if component.is_empty() {
        Some("components cannot be empty")
    } else if component.len() > limit {
        Some(length_reason)
    } else if component.chars().any(char::is_control) {
        Some("components cannot contain control characters")
    } else if component.contains("://") || component.starts_with("//") {
        Some("components must be identifiers, not URLs")
    } else {
        None
    };
    match reason {
        Some(reason) => Err(StoreError::InvalidKey { reason }),
        None => Ok(()),
    }
}
