//! What every HTTPS client Panorama builds shares with a browser: certificates are checked by
//! the operating system, so a root the machine trusts (an antivirus that inspects HTTPS, a
//! company or school network) is trusted here too, and the system's proxy settings are
//! followed unless a client opts out.

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use rustls_platform_verifier::BuilderVerifierExt;

/// Sent to addons and the Stremio API, which see one from every other client.
pub const USER_AGENT: &str = concat!("Panorama/", env!("CARGO_PKG_VERSION"));

/// The TLS setup trusting what the operating system trusts, built once. `None` when the
/// system's verifier can't start; the bundled roots are used then.
fn system_tls() -> Option<rustls::ClientConfig> {
    static CONFIG: OnceLock<Option<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            // rustls deprecates `ring` for lacking post-quantum key exchange. Its replacement,
            // aws-lc-rs, needs a C toolchain in every build; moving is a decision of its own.
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let mut config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .ok()?
                .with_platform_verifier()
                .ok()?
                .with_no_client_auth();
            // reqwest offers this itself only for a setup it builds. HTTP/2 is for the clients
            // that ask for it: see [`with_shared_connection`].
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Some(config)
        })
        .clone()
}

/// The operating system's certificate checks for a client that isn't reqwest, or an error when
/// the system's verifier can't start.
pub(crate) fn system_verifier(
    provider: Arc<rustls::crypto::CryptoProvider>,
) -> std::io::Result<Arc<dyn rustls::client::danger::ServerCertVerifier>> {
    rustls_platform_verifier::Verifier::new(provider)
        .map(|verifier| Arc::new(verifier) as _)
        .map_err(std::io::Error::other)
}

/// `builder` checking certificates with the operating system. Applied where a production
/// client is built, after any test has had its chance to add its own root instead.
pub fn with_system_tls(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    match system_tls() {
        Some(config) => builder.use_preconfigured_tls(config),
        None => builder.use_rustls_tls().http1_only(),
    }
}

/// `builder` sending its requests over one HTTP/2 connection where the server can, for a client
/// that asks one host many small things at once: each would otherwise wait for a connection of
/// its own. Apply after [`with_system_tls`], which it replaces.
pub(crate) fn with_shared_connection(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    let Some(mut config) = system_tls() else {
        return builder;
    };
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    builder
        .use_preconfigured_tls(config)
        // One dead connection, as after sleep or a change of network, would hold up everything.
        .http2_keep_alive_interval(Duration::from_secs(10))
        .http2_keep_alive_timeout(Duration::from_secs(4))
}

/// A client builder with the operating system's certificate checks.
pub fn builder() -> reqwest::ClientBuilder {
    with_system_tls(reqwest::Client::builder())
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    #[ignore = "reaches the internet"]
    async fn a_public_site_verifies_against_the_system_store() {
        let client = super::builder().build().unwrap();
        let response = client.get("https://www.cloudflare.com/").send().await;
        assert!(response.is_ok(), "{response:?}");
    }

    #[tokio::test]
    #[ignore = "reaches the internet"]
    async fn only_a_client_that_asks_for_it_uses_http2() {
        let url = "https://panorama.pbilly.dev/";
        let plain = super::builder().build().unwrap();
        let shared = super::with_shared_connection(super::builder());
        let shared = shared.build().unwrap();
        let version = |response: reqwest::Response| response.version();
        let plain = plain.get(url).send().await.map(version).unwrap();
        let shared = shared.get(url).send().await.map(version).unwrap();
        assert_eq!(plain, reqwest::Version::HTTP_11);
        assert_eq!(shared, reqwest::Version::HTTP_2);
    }

    #[test]
    fn the_system_verifier_starts() {
        assert!(super::system_tls().is_some());
    }
}
