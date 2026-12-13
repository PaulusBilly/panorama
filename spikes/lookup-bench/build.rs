//! Generates the two modules under test from the app's working tree. Every edit is listed here;
//! each one fails the build if its anchor no longer appears exactly once.
use std::{env, fs, path::Path};

fn swap(source: &str, from: &str, to: &str) -> String {
    assert_eq!(source.matches(from).count(), 1, "anchor moved: {from}");
    source.replacen(from, to, 1)
}

fn main() {
    let here = env::var("CARGO_MANIFEST_DIR").unwrap();
    let out = env::var("OUT_DIR").unwrap();
    let read = |path: &str| {
        let path = Path::new(&here).join("../..").join(path);
        println!("cargo:rerun-if-changed={}", path.display());
        fs::read_to_string(path).unwrap()
    };
    // `include!` rejects inner docs; `mod tests` needs an absolute path from a generated file,
    // and `access` is a child module so it can reach the private API without changing it.
    let finish = |source: String, tests: &str, access: &str| {
        let source = source.replace("\n//!", "\n//").replacen("//!", "//", 1);
        swap(
            &source,
            "#[cfg(test)]\nmod tests;",
            &format!(
                "#[cfg(test)]\n#[path = \"{here}/../../{tests}\"]\nmod tests;\n\
                 #[path = \"{here}/src/{access}\"]\npub mod access;"
            ),
        )
    };

    let dns = read("crates/panorama-core/src/stremio/dns.rs");
    // `access` rebuilds this client with one more root certificate, so it must stay the same.
    swap(
        &dns,
        "reqwest::Client::builder()
            .use_rustls_tls()
            .https_only(https_only)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timing.query)
            .build()",
        "",
    );
    let tests = "crates/panorama-core/src/stremio/dns/tests.rs";
    fs::write(format!("{out}/dns.rs"), finish(dns, tests, "dns_access.rs")).unwrap();
    swap(
        &read("crates/panorama-core/src/stremio/fetch.rs"),
        "pub(super) const CONNECT: Duration = Duration::from_secs(15);",
        "",
    );

    // Drops only the GPUI glue: `impl AppState` and `lookup_task`.
    let lookups = read("crates/panorama-app/src/source_lookup.rs");
    let start = lookups.find("/// How a fixture run answers").unwrap();
    let end = lookups.find("/// The id whose sources speak").unwrap();
    let lookups = format!("{}{}", &lookups[..start], &lookups[end..]);
    let lookups = swap(
        &lookups,
        "use crate::{\n    app_state::AppState,\n    services::{Job, Services},\n};\n",
        "",
    );
    let lookups = swap(&lookups, "use gpui::{Context, Task};", "use gpui::Task;");
    let tests = "crates/panorama-app/src/source_lookup/tests.rs";
    let lookups = finish(lookups, tests, "source_access.rs");
    fs::write(format!("{out}/source_lookup.rs"), lookups).unwrap();

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../crates/panorama-core/src/stremio/dns/tests.rs");
    println!("cargo:rerun-if-changed=../../crates/panorama-app/src/source_lookup/tests.rs");
}
