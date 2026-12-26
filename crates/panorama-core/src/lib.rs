pub mod addons;
pub mod credits;
pub mod debrid;
mod destination;
pub mod discord;
mod dns;
mod guarded;
pub mod http;
pub mod images;
mod loopback;
pub mod mdblist;
pub mod media;
mod metadata_http;
pub mod mubi;
pub mod net;
pub mod party;
pub mod skip;
pub mod store;
pub mod stremio;
pub mod subtitle_sync;
pub mod tmdb;
pub mod torrent;
pub mod trailer;

#[cfg(test)]
mod test_tracing;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
