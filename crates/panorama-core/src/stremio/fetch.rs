use std::{sync::Arc, time::Duration};

use http::{Method, Request};
use serde::{Deserialize, Serialize};
use stremio_core::{
    constants::API_URL,
    runtime::{ConditionalSend, EnvError},
};
use url::{Host, Origin, Url};

use crate::dns::SecureDns;

use super::{
    CoreError, CoreErrorKind,
    env::State,
    problem::{self, Cause},
};

pub(super) const BODY_LIMIT: usize = 8 * 1024 * 1024;
pub(super) const TIMEOUT: Duration = Duration::from_secs(30);
/// How long finding, connecting to and shaking hands with a server may take. A network that
/// filters a host by name often lets the connection open and then drops the handshake, which
/// would otherwise look like a server that's slow to answer. The secure lookup may use at
/// most four seconds of it, so the system resolver still gets its turn.
pub(super) const CONNECT: Duration = crate::dns::CONNECT;

pub(super) fn redirect_error(
    url: &Url,
    previous: &[Url],
    override_origin: Option<&Origin>,
) -> Option<&'static str> {
    if previous.len() >= 10 {
        return Some("redirect limit reached");
    }
    if url.scheme() != "https" {
        return Some("HTTPS is required for redirects");
    }
    if let Some(first) = previous.first()
        && first.origin() != API_URL.origin()
        && override_origin != Some(&first.origin())
        && !crate::addons::manage::forbidden_host(first)
        && crate::addons::manage::forbidden_host(url)
    {
        return Some("redirect host is forbidden");
    }
    if let Some(first) = previous.first()
        && (first.origin() == API_URL.origin() || override_origin == Some(&first.origin()))
        && url.origin() != first.origin()
    {
        return Some("API redirects must keep the same origin");
    }
    None
}

pub(super) fn client(
    api_base: Option<&Url>,
) -> Result<(reqwest::Client, Option<SecureDns>), CoreError> {
    let mut builder = client_builder(api_base)?;
    // Tests point the client at a server on this computer that they trust by hand; every
    // other client checks certificates with the operating system and can fall back to a
    // secure lookup. The app itself names the real API, so this can't key on `None`.
    let real = !local(api_base);
    if real {
        builder = crate::http::with_system_tls(builder);
    }
    let dns = real.then(SecureDns::new).flatten();
    if let Some(dns) = &dns {
        builder = builder.dns_resolver(Arc::new(dns.clone()));
    }
    let client = builder
        .build()
        .map_err(|_| CoreError::from(CoreErrorKind::Environment))?;
    Ok((client, dns))
}

/// Lets the resolver know a connection failed, so a bad secure answer isn't reused. The
/// error's own URL names the host that failed, a redirect target included.
fn connect_failed(state: &State, url: &Url, error: &reqwest::Error) {
    problem::record(error.url().unwrap_or(url).host_str(), Cause::of(error));
    if error.is_connect()
        && let (Some(dns), Some(host)) = (&state.dns, error.url().unwrap_or(url).host_str())
    {
        dns.connect_failed(host);
    }
}

/// Whether the API is overridden with a server on this computer, as tests do.
fn local(api_base: Option<&Url>) -> bool {
    api_base.is_some_and(|base| match base.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    })
}

pub(super) fn client_builder(api_base: Option<&Url>) -> Result<reqwest::ClientBuilder, CoreError> {
    if let Some(base) = api_base {
        let loopback = local(api_base);
        if (base.scheme() != "https" && !(base.scheme() == "http" && loopback))
            || !base.username().is_empty()
            || base.password().is_some()
            || base.path() != "/"
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err(CoreErrorKind::Environment.into());
        }
    }
    let override_origin = api_base.map(Url::origin);
    Ok(reqwest::Client::builder()
        .use_rustls_tls()
        .user_agent(crate::http::USER_AGENT)
        .referer(false)
        .https_only(!local(api_base))
        .redirect(reqwest::redirect::Policy::custom(
            move |attempt| match redirect_error(
                attempt.url(),
                attempt.previous(),
                override_origin.as_ref(),
            ) {
                Some(reason) => attempt.error(reason),
                None => attempt.follow(),
            },
        ))
        .connect_timeout(CONNECT)
        .timeout(TIMEOUT))
}

pub(super) async fn fetch<
    IN: Serialize + ConditionalSend + 'static,
    OUT: for<'de> Deserialize<'de> + ConditionalSend + 'static,
>(
    state: Arc<State>,
    request: Request<IN>,
) -> Result<OUT, EnvError> {
    let (parts, body) = request.into_parts();
    let mut url = Url::parse(&parts.uri.to_string())
        .map_err(|_| EnvError::Fetch("invalid request URL".into()))?;
    let core_api = url.origin() == API_URL.origin();
    let mut loopback_override = false;
    if core_api && let Some(base) = &state.api_base {
        loopback_override = base.scheme() == "http";
        url.set_scheme(base.scheme())
            .map_err(|_| EnvError::Fetch("invalid override scheme".into()))?;
        url.set_host(base.host_str())
            .map_err(|_| EnvError::Fetch("invalid override host".into()))?;
        url.set_port(base.port())
            .map_err(|_| EnvError::Fetch("invalid override port".into()))?;
    }
    if url.scheme() != "https" && !loopback_override {
        return Err(EnvError::Fetch("HTTPS is required".into()));
    }
    let mut builder = state
        .client
        .request(parts.method.clone(), url.clone())
        .headers(parts.headers);
    if parts.method != Method::GET && parts.method != Method::HEAD {
        let bytes = serde_json::to_vec(&body)
            .map_err(|_| EnvError::Serde("request serialization failed".into()))?;
        builder = builder
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(bytes);
    }
    if let Some(deadline) = crate::addons::resource_deadline() {
        builder = builder.timeout(deadline);
    }
    let mut response = builder.send().await.map_err(|error| {
        connect_failed(&state, &url, &error);
        network_error(error)
    })?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        problem::record(response.url().host_str(), Cause::status(status));
        return Err(EnvError::Fetch(format!("HTTP status {status}")));
    }
    if response
        .content_length()
        .is_some_and(|length| length > BODY_LIMIT as u64)
    {
        return Err(EnvError::Fetch("response exceeds 8 MiB".into()));
    }
    let mut bytes = Vec::new();
    let host = response.url().host_str().map(str::to_owned);
    let failed = |error: reqwest::Error| {
        problem::record(host.as_deref(), Cause::of(&error));
        network_error(error)
    };
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if chunk.len() > BODY_LIMIT - bytes.len() {
            return Err(EnvError::Fetch("response exceeds 8 MiB".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    crate::addons::capture_metadata(&bytes);
    serde_json::from_slice(&bytes)
        .map_err(|_| EnvError::Serde("response deserialization failed".into()))
}

fn network_error(error: reqwest::Error) -> EnvError {
    EnvError::Fetch(
        if error.is_timeout() && !error.is_connect() {
            "request timed out"
        } else {
            "request failed"
        }
        .into(),
    )
}

pub(super) async fn manifest(
    state: Arc<State>,
    url: &str,
) -> Result<Vec<u8>, crate::addons::manage::InstallError> {
    use crate::addons::manage::InstallError;
    const LIMIT: usize = 256 * 1024;
    let mut response = state.client.get(url).send().await.map_err(|error| {
        if let Ok(url) = Url::parse(url) {
            connect_failed(&state, &url, &error);
        }
        if error.is_timeout() && !error.is_connect() {
            InstallError::Timeout
        } else {
            InstallError::Network
        }
    })?;
    if !response.status().is_success() {
        problem::record(
            response.url().host_str(),
            Cause::status(response.status().as_u16()),
        );
        return Err(InstallError::Network);
    }
    if response
        .content_length()
        .is_some_and(|length| length > LIMIT as u64)
    {
        return Err(InstallError::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| InstallError::Network)? {
        if chunk.len() > LIMIT - bytes.len() {
            return Err(InstallError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Asks for an addon's manifest and reads only the status, to see whether its server answers.
pub(super) async fn reach(
    state: Arc<State>,
    url: Url,
    deadline: Duration,
) -> crate::addons::Health {
    use crate::addons::Health;
    match state.client.get(url.clone()).timeout(deadline).send().await {
        Ok(response) if response.status().is_success() => Health::Reachable,
        Ok(response) => {
            problem::record(
                response.url().host_str(),
                Cause::status(response.status().as_u16()),
            );
            Health::Failing
        }
        Err(error) => {
            connect_failed(&state, &url, &error);
            failure(error.is_connect(), error.is_timeout())
        }
    }
}

pub(super) fn failure(connect: bool, timeout: bool) -> crate::addons::Health {
    use crate::addons::Health;
    if timeout && !connect {
        Health::Slow
    } else {
        Health::Unreachable
    }
}
