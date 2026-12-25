rust_repo
for m in catalog credits posters trailers ratings; do
  call="fetch_json(url)"; case $m in credits|ratings) call="fetch_json_within(url, LIMIT)";; esac
  put crates/core/src/net/$m.rs <<F
use super::http::*;

pub async fn $m(url: &str) -> Result<Vec<u8>, Error> {
    $call.await
}
F
done
printf 'pub mod catalog;\npub mod credits;\npub mod posters;\npub mod trailers;\npub mod ratings;\npub mod http;\n' > crates/core/src/net/mod.rs
printf 'pub async fn fetch_json(url: &str) -> Result<Vec<u8>, Error> { todo!() }\npub async fn fetch_json_within(url: &str, limit: Duration) -> Result<Vec<u8>, Error> { todo!() }\n' > crates/core/src/net/http.rs
printf '#[test]\nfn loads_catalog() {}\n' > crates/core/src/net/catalog_tests.rs
printf '#[test]\nfn loads_ratings() {}\n' > crates/core/src/net/ratings_tests.rs
printf '`fetch_json` is documented here.\n' | put notes/net.md
printf '[net]\ntimeout_secs = 8\n' | put config/default.toml
commit_all "Add the network layer"
