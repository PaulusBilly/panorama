//! A friend's own TorBox key, for playing a party's film on their own account when their addons
//! don't list the host's copy. Kept in the app's store beside the Stremio sign-in, which holds
//! its secret the same way, and never sent anywhere but TorBox.
use panorama_core::{
    debrid::ApiKey,
    store::{Key, Store},
};

const NAME: &str = "torboxKey";

pub fn load(store: &Store) -> Option<ApiKey> {
    let key = Key::pref(NAME).ok()?;
    let bytes = store.get(&key).ok().flatten()?;
    ApiKey::new(std::str::from_utf8(&bytes).ok()?).ok()
}

/// Keeps `key`, or forgets the one kept when `None`.
pub fn save(store: &Store, key: Option<&ApiKey>) -> bool {
    let Ok(name) = Key::pref(NAME) else {
        return false;
    };
    match key {
        Some(key) => store.set(&name, key.secret().as_bytes()).is_ok(),
        None => store.remove(&name).is_ok(),
    }
}
