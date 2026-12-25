rust_repo
for m in store sync export; do printf 'use crate::favourites::Favourite;\n\npub fn %s_favourites(all: &[Favourite]) -> usize {\n    all.len()\n}\n' $m | put crates/core/src/$m.rs; done
printf 'pub struct Favourite {\n    pub film: String,\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn favourite_keeps_its_film() {}\n}\n' > crates/core/src/favourites.rs
printf 'pub mod favourites;\npub mod store;\npub mod sync;\npub mod export;\n' >> crates/core/src/lib.rs
printf '/// Heart on a film card.\npub fn favourite_icon(on: bool) -> &'"'"'static str {\n    if on { "heart-filled" } else { "heart" }\n}\n' > crates/app/src/heart.rs
printf 'pub mod heart;\n' >> crates/app/src/lib.rs
state during_test.sh <<'F'
printf '\n// TODO: queue names, not finished\npub fn queue(names: &[String]) -> String {\n    names.\n}\n' >> crates/app/src/party.rs
printf '// half-written\npub struct PartyQueue {\n' > crates/app/src/party_queue.rs
F
commit_all "Add favourites"
