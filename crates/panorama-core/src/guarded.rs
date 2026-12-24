//! Requests to addresses that anyone can write: an addon's media links and artwork. They go
//! straight to the host, through [`SafeDns`], so no name can lead to this computer or its link.
//!
//! Some networks let only their proxy out. When a direct request can't get through and the
//! system has a proxy for that address, the proxy is asked instead. It looks the host up
//! itself, where [`SafeDns`] can't see, so it is never asked for a host that any resolver here has
//! placed at a forbidden address, for this computer or for anything only the local network knows.
//! Neither client follows redirects: every hop is a request of its own, checked the same way.
//!
//! The proxy is asked for HTTPS only, so all it gets is a tunnel. A host no resolver here could
//! find in time, or one that changes its answer, can still lead that tunnel to the proxy's own
//! computer or network, but nothing is asked or read there without a certificate for the host.

use std::{
    collections::HashMap,
    error::Error,
    fmt, io,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use hyper_util::client::proxy::matcher::Matcher;
use reqwest::{
    Client, ClientBuilder, RequestBuilder, Response,
    dns::{Name, Resolve, Resolving},
};
use tokio::time::Instant;
use url::{Origin, Url};

use crate::{
    destination::{ForbiddenDestination, is_forbidden, names_forbidden_address, proxy_may_visit},
    dns::SafeDns,
};

/// How long a direct connection may take, name and handshake included. Under the media proxy's
/// stall timeout (8 s), so the host's next try can use the secure lookup.
const CONNECT: Duration = Duration::from_secs(7);
/// The same when a proxy can be asked next, which must fit in that timeout too.
const CONNECT_BEFORE_PROXY: Duration = Duration::from_secs(4);
const CONNECT_THROUGH_PROXY: Duration = Duration::from_secs(10);
/// How long an origin only the proxy could reach is asked for there first.
const PROXY_FIRST: Duration = Duration::from_secs(5 * 60);
const MAX_ORIGINS: usize = 256;

struct Proxied {
    proxy: SystemProxy,
    /// Shorter direct connect budget for proxy-eligible HTTPS hosts, leaving room for fallback.
    direct_before_proxy: Client,
    client: Client,
}

pub(crate) struct GuardedClient {
    direct: Client,
    dns: SafeDns,
    proxied: Option<Proxied>,
    proxy_first: ProxyFirst,
}

/// Why a [`GuardedClient`] got no response.
#[derive(Debug)]
pub(crate) enum GuardedError {
    /// The URL itself names a forbidden address, so nothing was sent.
    Forbidden(ForbiddenDestination),
    Request(reqwest::Error),
}

impl GuardedError {
    pub(crate) fn is_timeout(&self) -> bool {
        matches!(self, Self::Request(error) if error.is_timeout())
    }
}

impl From<reqwest::Error> for GuardedError {
    fn from(error: reqwest::Error) -> Self {
        Self::Request(error)
    }
}

impl fmt::Display for GuardedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("guarded request failed")
    }
}

impl Error for GuardedError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(match self {
            Self::Forbidden(error) => error,
            Self::Request(error) => error,
        })
    }
}

impl GuardedClient {
    /// `builder` starts both clients.
    pub(crate) fn new(builder: impl Fn() -> ClientBuilder) -> reqwest::Result<Self> {
        Self::build(SafeDns::new(), SystemProxy::detect(), || {
            crate::http::with_system_tls(builder())
        })
    }

    pub(crate) fn build(
        dns: SafeDns,
        proxy: Option<SystemProxy>,
        builder: impl Fn() -> ClientBuilder,
    ) -> reqwest::Result<Self> {
        let builder = || builder().redirect(reqwest::redirect::Policy::none());
        let direct = builder()
            .no_proxy()
            .dns_resolver(Arc::new(dns.clone()))
            .connect_timeout(CONNECT)
            .build()?;
        let proxied = match proxy {
            Some(proxy) => {
                let direct_before_proxy = builder()
                    .no_proxy()
                    .dns_resolver(Arc::new(dns.clone()))
                    .connect_timeout(CONNECT_BEFORE_PROXY)
                    .build()?;
                let client = proxy
                    .configure(
                        builder()
                            .dns_resolver(Arc::new(ProxyDns(proxy.hosts())))
                            .connect_timeout(CONNECT_THROUGH_PROXY),
                    )
                    .build()?;
                Some(Proxied {
                    proxy,
                    direct_before_proxy,
                    client,
                })
            }
            None => None,
        };
        Ok(Self {
            direct,
            dns,
            proxied,
            proxy_first: ProxyFirst::default(),
        })
    }

    /// Sends a request for `url`, which `request` makes with the client it is given: at most
    /// once directly and once through the system's proxy, so it must be safe to repeat.
    pub(crate) async fn send(
        &self,
        url: &Url,
        request: impl Fn(&Client) -> RequestBuilder,
    ) -> Result<Response, GuardedError> {
        if names_forbidden_address(url) {
            return Err(GuardedError::Forbidden(ForbiddenDestination));
        }
        let mut asked_proxy = false;
        if let Some(proxied) = self.proxy_for(url)
            && let Some(attempt) = self.proxy_first.attempt(url.origin())
        {
            let result = request(&proxied.client).send().await;
            attempt.end(result.is_ok());
            if let Ok(response) = result {
                return Ok(response);
            }
            asked_proxy = true;
        }
        // Only destinations that can fall back to the proxy share the shorter direct deadline.
        let direct = match self.proxy_for(url).filter(|_| !asked_proxy) {
            Some(proxied) => &proxied.direct_before_proxy,
            None => &self.direct,
        };
        let error = match request(direct).send().await {
            Ok(response) => return Ok(response),
            Err(error) => error,
        };
        if is_forbidden(&error) || error.is_builder() {
            return Err(error.into());
        }
        if error.is_connect()
            && let Some(host) = error.url().unwrap_or(url).host_str()
        {
            self.dns.connect_failed(host);
        }
        // Asked again, since the lookup just made may have placed the host here.
        let Some(proxied) = self.proxy_for(url).filter(|_| !asked_proxy) else {
            return Err(error.into());
        };
        let unreachable = error.is_connect() || error.is_timeout();
        let response = request(&proxied.client).send().await.map_err(|_| error)?;
        if unreachable {
            self.proxy_first.add(url.origin());
        }
        Ok(response)
    }

    /// The proxy's clients, if there is one for `url` and it may be asked.
    fn proxy_for(&self, url: &Url) -> Option<&Proxied> {
        let proxied = self.proxied.as_ref()?;
        let suspect = url.host_str().is_some_and(|host| self.dns.suspects(host));
        (proxied.proxy.applies(url) && !suspect).then_some(proxied)
    }
}

/// Origins the proxy reached after a direct connection failed, and until when each is asked for
/// there first, so a film doesn't wait out a direct connection for every part of it.
#[derive(Default)]
struct ProxyFirst(Mutex<HashMap<Origin, Instant>>);

impl ProxyFirst {
    fn lock(&self) -> MutexGuard<'_, HashMap<Origin, Instant>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn add(&self, origin: Origin) {
        let now = Instant::now();
        let mut origins = self.lock();
        origins.retain(|_, until| *until > now);
        if origins.len() >= MAX_ORIGINS
            && !origins.contains_key(&origin)
            && let Some(oldest) = origins
                .iter()
                .min_by_key(|(_, until)| **until)
                .map(|(origin, _)| origin.clone())
        {
            origins.remove(&oldest);
        }
        origins.insert(origin, now + PROXY_FIRST);
    }

    /// Starts asking the proxy first, if that is how `origin` is reached.
    fn attempt(&self, origin: Origin) -> Option<Attempt<'_>> {
        let now = Instant::now();
        let known = self.lock().get(&origin).is_some_and(|until| now < *until);
        known.then_some(Attempt {
            origins: self,
            origin,
            since: now,
            worked: None,
        })
    }
}

/// One request that asks the proxy first. Its origin is forgotten if that fails, or if the
/// caller gives up after waiting as long as a direct connection may take: a proxy that no longer
/// answers can outlast the caller's own timeout, and would otherwise be asked first every time.
struct Attempt<'a> {
    origins: &'a ProxyFirst,
    origin: Origin,
    since: Instant,
    worked: Option<bool>,
}

impl Attempt<'_> {
    fn end(mut self, worked: bool) {
        self.worked = Some(worked);
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        let keep = self
            .worked
            .unwrap_or_else(|| self.since.elapsed() < CONNECT_BEFORE_PROXY);
        if !keep {
            self.origins.lock().remove(&self.origin);
        }
    }
}

/// The proxy the environment or the system names, read once like reqwest's own.
#[derive(Clone)]
pub(crate) struct SystemProxy {
    rules: Arc<Matcher>,
    /// Stands in for the system's settings.
    #[cfg(test)]
    address: Option<String>,
}

impl SystemProxy {
    /// `None` when there is none, so nothing is ever tried twice.
    fn detect() -> Option<Self> {
        let proxy = Self {
            rules: Arc::new(Matcher::from_system()),
            #[cfg(test)]
            address: None,
        };
        (!proxy.hosts().is_empty()).then_some(proxy)
    }

    #[cfg(test)]
    pub(crate) fn at(address: &str, except: &str) -> Self {
        Self {
            rules: Arc::new(Matcher::builder().all(address).no(except).build()),
            address: Some(address.to_owned()),
        }
    }

    /// Makes `builder` use this proxy, which it does by itself for the system's.
    fn configure(&self, builder: ClientBuilder) -> ClientBuilder {
        #[cfg(test)]
        if let Some(address) = &self.address {
            return builder.proxy(reqwest::Proxy::all(address).unwrap());
        }
        builder
    }

    /// The proxy for `url`, if it is a kind reqwest is built to use.
    fn intercept(&self, url: &str) -> Option<http::Uri> {
        let proxy = self.rules.intercept(&url.parse().ok()?)?;
        matches!(proxy.uri().scheme_str(), Some("http" | "https")).then(|| proxy.uri().clone())
    }

    /// Whether `url` goes through the proxy and may.
    fn applies(&self, url: &Url) -> bool {
        proxy_may_visit(url) && self.intercept(url.as_str()).is_some()
    }

    /// The proxy's own host, for HTTPS: the only scheme it is ever asked for. Probing several
    /// unrelated targets avoids `NO_PROXY` rules such as `.invalid` disabling the proxy globally.
    fn hosts(&self) -> Vec<String> {
        const PROBES: [&str; 3] = [
            "https://proxy-check.invalid/",
            "https://proxy-check.example/",
            "https://proxy-check.test/",
        ];
        let mut found: Vec<String> = Vec::new();
        for probe in PROBES {
            if let Some(host) = self
                .intercept(probe)
                .and_then(|proxy| proxy.host().map(str::to_owned))
                && !found
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&host))
            {
                found.push(host);
            }
        }
        found
    }
}

/// Finds the proxy itself and nothing else, so its client can't reach a host any other way.
struct ProxyDns(Vec<String>);

impl Resolve for ProxyDns {
    fn resolve(&self, name: Name) -> Resolving {
        let known = self
            .0
            .iter()
            .any(|host| host.eq_ignore_ascii_case(name.as_str()));
        Box::pin(async move {
            if !known {
                return Err(io::Error::other("only the proxy is looked up").into());
            }
            let addresses = tokio::net::lookup_host((name.as_str(), 0)).await?;
            Ok(Box::new(addresses.collect::<Vec<_>>().into_iter()) as _)
        })
    }
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
