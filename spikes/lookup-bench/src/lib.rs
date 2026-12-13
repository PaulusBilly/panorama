//! Panorama's current secure resolver and source lookup cache next to Hickory DNS and Moka.
//! The current code is compiled from the app's working tree, see `build.rs`.

// The included files name these crates; the items they use are below.
extern crate self as gpui;
extern crate self as panorama_core;

#[path = "../../../crates/panorama-core/src/addons/types.rs"]
pub mod addons;

pub mod stremio {
    pub(crate) mod fetch {
        #[cfg(test)]
        pub(crate) const CONNECT: std::time::Duration = std::time::Duration::from_secs(15);
    }
    #[allow(dead_code)]
    pub mod dns {
        include!(concat!(env!("OUT_DIR"), "/dns.rs"));
    }
}

#[allow(dead_code)]
pub mod source_lookup {
    include!(concat!(env!("OUT_DIR"), "/source_lookup.rs"));
}

pub mod cache;
pub mod doh;
pub mod hickory;
pub mod payload;
pub mod stats;

pub mod credits {
    use serde::{Deserialize, Serialize};
    /// Field of `FilmDetails`, which nothing here uses.
    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    pub struct Person {
        pub name: String,
        pub role: String,
        pub photo: Option<url::Url>,
    }
}

pub mod ticket {
    /// Stands in for the film page's cached quality badge, which nothing here computes.
    #[derive(Clone, Copy, Debug)]
    pub struct SourceQuality;
}

/// `gpui::Task`: dropping it stops the work, as GPUI's does.
pub enum Task<T> {
    Ready(T),
    Running(tokio::task::JoinHandle<T>),
}

impl<T> Task<T> {
    pub fn ready(value: T) -> Self {
        Self::Ready(value)
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        if let Self::Running(task) = self {
            task.abort();
        }
    }
}

#[cfg(test)]
pub mod fixtures {
    pub fn streams(empty: bool) -> crate::addons::StreamsEvent {
        if empty {
            return crate::addons::StreamsEvent::NoSources;
        }
        crate::addons::StreamsEvent::Groups(crate::payload::groups("fixture", &[1]).into())
    }
}
