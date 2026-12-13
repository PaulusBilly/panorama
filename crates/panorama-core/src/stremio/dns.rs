//! Addon and account hosts are looked up by the system first, as browsers and the other
//! Stremio clients do. DNS-over-HTTPS stands in for a host when the system can't find it, or
//! when a connection to the addresses it gave failed, so a network whose resolver hides or
//! redirects a host (as some ISPs do for streaming addons) still reaches it.
//!
//! The resolvers are asked in order, one at a time while they answer. When the first one stalls
//! or fails and the next one answers, new hosts start with that one for [`Timing::prefer`], so
//! only the first host waits out the stall (see [`Cache::route`] and [`Cache::learn`]).
//!
//! When the secure lookup is used: the system lookup failed or found nothing, or a connection
//! to the addresses it gave failed (see [`SecureDns::connect_failed`]). The system answers
//! again whenever the secure lookup can't: both public resolvers are unreachable or slower
//! than [`Timing::budget`], neither returns an address, or a connection to the addresses they
//! gave failed too. Certificate checks are unchanged either way: reqwest still verifies the
//! server against the host name.

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::{
    FutureExt, StreamExt,
    future::{BoxFuture, Either, Shared, select},
    stream::FuturesUnordered,
};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::Deserialize;

/// Resolvers reached by IP, so looking them up never needs DNS itself.
const RESOLVERS: [&str; 2] = ["https://1.1.1.1/dns-query", "https://8.8.8.8/resolve"];
const SHORTEST: Duration = Duration::from_secs(60);
const LONGEST: Duration = Duration::from_secs(30 * 60);
/// Hosts kept at once; addon setups name a handful, so this only guards against growth.
const MAX_HOSTS: usize = 256;

/// How long each step of a secure lookup may take.
#[derive(Clone, Copy, Debug)]
pub(super) struct Timing {
    /// One HTTP request to one resolver, connection included.
    pub query: Duration,
    /// When the next resolver is asked if the current one hasn't produced an address.
    pub hedge: Duration,
    /// How long a usable answer for one address family waits for the other (RFC 8305's
    /// resolution delay), so a slow AAAA never holds back a working A record.
    pub grace: Duration,
    /// The whole secure lookup. The 15 s connection deadline keeps the rest for the system
    /// resolver and the connection itself.
    pub budget: Duration,
    /// After every resolver failed to answer at all, lookups go straight to the system
    /// resolver for this long instead of paying the budget per host.
    pub down: Duration,
    /// After a fallback resolver stood in for a stalled or failed first one, new lookups start
    /// with it for this long before one of them tries the first resolver again.
    pub prefer: Duration,
    /// After a connection to the system's addresses fails, the host is looked up securely
    /// for this long.
    pub escalate: Duration,
    /// Connection failures this soon after a host switched lookups came from connections
    /// opened before the switch, so they don't switch it again.
    pub settle: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            query: Duration::from_secs(3),
            hedge: Duration::from_secs(1),
            grace: Duration::from_millis(50),
            budget: Duration::from_secs(4),
            down: Duration::from_secs(30),
            prefer: Duration::from_secs(2 * 60),
            escalate: Duration::from_secs(10 * 60),
            settle: super::fetch::CONNECT,
        }
    }
}

type SystemLookup =
    Arc<dyn Fn(String) -> BoxFuture<'static, io::Result<Vec<SocketAddr>>> + Send + Sync>;
type InFlight = Shared<BoxFuture<'static, Option<Vec<IpAddr>>>>;

/// A fallback resolver that new lookups start with, until it's time to try the first again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Preferred {
    resolver: usize,
    until: Instant,
}

/// Which resolver a lookup starts with, and the preference in force when it chose.
#[derive(Clone, Copy, Debug)]
struct Route {
    first: usize,
    generation: u64,
}

/// What a lookup showed about the resolver it started with.
#[derive(Clone, Copy, Debug)]
enum Showed {
    /// It answered, with addresses or without.
    Answered,
    /// It stalled or failed, and this one gave the addresses.
    StoodIn(usize),
    /// It stalled or failed, and another one only said the host has no addresses.
    OnlyNegative,
    /// No resolver answered.
    Nothing,
}

#[derive(Default)]
struct Cache {
    /// Addresses for a host, until its records expire.
    hosts: HashMap<String, (Vec<IpAddr>, Instant)>,
    /// One running secure lookup per host, joined by every caller.
    running: HashMap<String, InFlight>,
    /// Hosts whose system addresses failed to connect, looked up securely until this instant.
    escalated: HashMap<String, Instant>,
    /// When each host last switched lookups.
    switched: HashMap<String, Instant>,
    /// Every resolver failed to answer; skip them until this instant.
    down_until: Option<Instant>,
    /// The resolver that last stood in for the first one.
    preferred: Option<Preferred>,
    generation: u64,
}

impl Cache {
    /// Where a new lookup starts. Once a preference runs out, the next lookup tries the first
    /// resolver again and the others keep the fallback meanwhile, so at most one host per
    /// `prefer` waits on a resolver that is still stalled.
    fn route(&mut self, now: Instant, prefer: Duration) -> Route {
        let first = match &mut self.preferred {
            Some(preferred) if now < preferred.until => preferred.resolver,
            Some(preferred) => {
                preferred.until = now + prefer;
                self.generation += 1;
                0
            }
            None => 0,
        };
        Route {
            first,
            generation: self.generation,
        }
    }

    /// Applies what a lookup showed. A resolver that only said the host has no addresses has
    /// still answered: that is about the name, so it neither costs a resolver its place nor
    /// earns a fallback one.
    ///
    /// A lookup that started under another preference is ignored, so a burst that stalled
    /// together can't prolong a preference, nor a late answer undo a newer one.
    fn learn(&mut self, route: Route, showed: Showed, now: Instant, timing: &Timing) {
        if self.generation != route.generation {
            return;
        }
        let next = match (showed, route.first) {
            // The first resolver works (again).
            (Showed::Answered, 0) => None,
            (Showed::Answered, _) => self.preferred,
            // It stalled or failed: start with the one that stood in for it.
            (Showed::StoodIn(resolver), 0) => Some(Preferred {
                resolver,
                until: now + timing.prefer,
            }),
            (Showed::OnlyNegative, 0) => self.preferred,
            // The fallback stalled or failed, so it loses its place at once.
            (Showed::StoodIn(_) | Showed::OnlyNegative | Showed::Nothing, _) => None,
        };
        if matches!(showed, Showed::Nothing) {
            self.down_until = Some(now + timing.down);
        }
        if next != self.preferred {
            self.preferred = next;
            self.generation += 1;
        }
    }

    fn insert(&mut self, host: &str, addresses: Vec<IpAddr>, until: Instant) {
        if self.hosts.len() >= MAX_HOSTS && !self.hosts.contains_key(host) {
            let now = Instant::now();
            self.hosts.retain(|_, (_, until)| *until > now);
            if self.hosts.len() >= MAX_HOSTS
                && let Some(oldest) = self
                    .hosts
                    .iter()
                    .min_by_key(|(_, (_, until))| *until)
                    .map(|(host, _)| host.clone())
            {
                self.hosts.remove(&oldest);
            }
        }
        self.hosts.insert(host.to_owned(), (addresses, until));
    }
}

#[derive(Clone)]
pub(super) struct SecureDns {
    client: reqwest::Client,
    resolvers: Arc<[String]>,
    timing: Timing,
    system: SystemLookup,
    cache: Arc<Mutex<Cache>>,
}

/// What one resolver said about one address family.
enum Family {
    Found(Vec<IpAddr>, Duration),
    /// The resolver answered without addresses.
    Empty,
    /// No usable answer: the request failed, timed out or was malformed.
    Failed,
}

/// What one resolver said about a host.
struct Outcome {
    addresses: Vec<IpAddr>,
    ttl: Duration,
    /// Some family answered, so the resolver itself is reachable.
    answered: bool,
    /// Both families answered; otherwise the result is cached briefly.
    complete: bool,
}

impl SecureDns {
    pub(super) fn new() -> Option<Self> {
        Self::build(
            RESOLVERS.iter().map(|r| (*r).to_owned()).collect(),
            Timing::default(),
            true,
            Arc::new(|host| {
                async move { Ok(tokio::net::lookup_host((host, 0)).await?.collect()) }.boxed()
            }),
        )
    }

    fn build(
        resolvers: Vec<String>,
        timing: Timing,
        https_only: bool,
        system: SystemLookup,
    ) -> Option<Self> {
        let client = crate::http::builder()
            .https_only(https_only)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timing.query)
            .build()
            .ok()?;
        Some(Self {
            client,
            resolvers: resolvers.into(),
            timing,
            system,
            cache: Arc::default(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(test)]
    fn cached(&self, host: &str) -> Option<Vec<IpAddr>> {
        let cache = self.lock();
        let (addresses, until) = cache.hosts.get(host)?;
        (Instant::now() < *until).then(|| addresses.clone())
    }

    /// A connection to `host` failed. If it went to the system's addresses, the host is looked
    /// up securely for a while; if it went to secure ones, the system gets the next turn.
    /// Either way one bad answer can't strand a host.
    pub(super) fn connect_failed(&self, host: &str) {
        let mut cache = self.lock();
        let now = Instant::now();
        let settle = self.timing.settle;
        if cache
            .switched
            .get(host)
            .is_some_and(|at| now.duration_since(*at) < settle)
        {
            return;
        }
        cache
            .switched
            .retain(|_, at| now.duration_since(*at) < settle);
        if cache.switched.len() < MAX_HOSTS {
            cache.switched.insert(host.to_owned(), now);
        }
        if cache
            .escalated
            .remove(host)
            .is_some_and(|until| now < until)
        {
            cache.hosts.remove(host);
            return;
        }
        cache.escalated.retain(|_, until| *until > now);
        if cache.escalated.len() < MAX_HOSTS {
            cache
                .escalated
                .insert(host.to_owned(), now + self.timing.escalate);
        }
    }

    /// Whether `host` is looked up securely first, after its system addresses failed.
    fn escalated(&self, host: &str) -> bool {
        self.lock()
            .escalated
            .get(host)
            .is_some_and(|until| Instant::now() < *until)
    }

    /// Securely resolved addresses, or `None` when the system resolver should answer.
    async fn secure(&self, host: &str) -> Option<Vec<IpAddr>> {
        let running = {
            let mut cache = self.lock();
            let now = Instant::now();
            if let Some((addresses, until)) = cache.hosts.get(host)
                && now < *until
            {
                return Some(addresses.clone());
            }
            if cache.down_until.is_some_and(|until| now < until) {
                return None;
            }
            match cache.running.get(host) {
                Some(running) => running.clone(),
                None => {
                    let running = self.start(host.to_owned());
                    cache.running.insert(host.to_owned(), running.clone());
                    running
                }
            }
        };
        running.await
    }

    /// Runs the lookup as its own task, so a caller that gives up leaves it for the others,
    /// and the task itself is bounded by the budget.
    fn start(&self, host: String) -> InFlight {
        let dns = self.clone();
        let work = async move {
            let found = dns.lookup(&host).await;
            let mut cache = dns.lock();
            cache.running.remove(&host);
            let (addresses, ttl) = found?;
            cache.insert(&host, addresses.clone(), Instant::now() + ttl);
            Some(addresses)
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => runtime
                .spawn(work)
                .map(|joined| joined.ok().flatten())
                .boxed()
                .shared(),
            Err(_) => work.boxed().shared(),
        }
    }

    /// Asks the resolver [`Cache::route`] picks, then the next one after `hedge` or as soon as
    /// the current one gives up, keeping the first address list any of them returns.
    async fn lookup(&self, host: &str) -> Option<(Vec<IpAddr>, Duration)> {
        let deadline = tokio::time::Instant::now() + self.timing.budget;
        let route = self.lock().route(Instant::now(), self.timing.prefer);
        let others = (0..self.resolvers.len()).filter(|index| *index != route.first);
        let mut order = std::iter::once(route.first)
            .chain(others)
            .take(self.resolvers.len())
            .peekable();
        let mut asking = FuturesUnordered::new();
        let mut answered = false;
        let mut first_answered = false;
        let mut found = None;
        let mut hedge = tokio::time::Instant::now();
        loop {
            if tokio::time::Instant::now() >= hedge
                && let Some(resolver) = order.next()
            {
                asking.push(async move {
                    let outcome = self.ask(&self.resolvers[resolver], host).await;
                    (resolver, outcome)
                });
                hedge = tokio::time::Instant::now() + self.timing.hedge;
            }
            if asking.is_empty() {
                break;
            }
            let more = order.peek().is_some();
            tokio::select! {
                Some((resolver, outcome)) = asking.next() => {
                    answered |= outcome.answered;
                    first_answered |= outcome.answered && resolver == route.first;
                    if !outcome.addresses.is_empty() {
                        let ttl = if outcome.complete { outcome.ttl } else { SHORTEST };
                        found = Some((resolver, outcome.addresses, ttl));
                        break;
                    }
                    // This one gave up, so the next needn't wait out the hedge.
                    hedge = tokio::time::Instant::now();
                }
                () = tokio::time::sleep_until(hedge), if more => {}
                () = tokio::time::sleep_until(deadline) => break,
            }
        }
        let now = Instant::now();
        let showed = match &found {
            _ if first_answered => Showed::Answered,
            Some((resolver, ..)) => Showed::StoodIn(*resolver),
            None if answered => Showed::OnlyNegative,
            None => Showed::Nothing,
        };
        self.lock().learn(route, showed, now, &self.timing);
        found.map(|(_, addresses, ttl)| (addresses, ttl))
    }

    /// A and AAAA together from one resolver. A usable family waits `grace` for the other.
    async fn ask(&self, resolver: &str, host: &str) -> Outcome {
        let a = self.query(resolver, host, "A").boxed();
        let aaaa = self.query(resolver, host, "AAAA").boxed();
        let (a, aaaa) = match select(a, aaaa).await {
            Either::Left((a, aaaa)) => {
                let aaaa = self.second(&a, aaaa).await;
                (Some(a), aaaa)
            }
            Either::Right((aaaa, a)) => {
                let a = self.second(&aaaa, a).await;
                (a, Some(aaaa))
            }
        };
        let mut outcome = Outcome {
            addresses: Vec::new(),
            ttl: LONGEST,
            answered: false,
            complete: true,
        };
        // A before AAAA, the order the sequential lookup returned.
        for family in [a, aaaa] {
            match family {
                Some(Family::Found(addresses, ttl)) => {
                    outcome.answered = true;
                    outcome.addresses.extend(addresses);
                    outcome.ttl = outcome.ttl.min(ttl);
                }
                Some(Family::Empty) => outcome.answered = true,
                Some(Family::Failed) | None => outcome.complete = false,
            }
        }
        outcome
    }

    async fn second(&self, first: &Family, other: BoxFuture<'_, Family>) -> Option<Family> {
        if matches!(first, Family::Found(..)) {
            tokio::time::timeout(self.timing.grace, other).await.ok()
        } else {
            Some(other.await)
        }
    }

    async fn query(&self, resolver: &str, host: &str, kind: &str) -> Family {
        let Ok(response) = self
            .client
            .get(resolver)
            .query(&[("name", host), ("type", kind)])
            .header(reqwest::header::ACCEPT, "application/dns-json")
            .send()
            .await
        else {
            return Family::Failed;
        };
        if !response.status().is_success() {
            return Family::Failed;
        }
        let Ok(answer) = response.json::<Answer>().await else {
            return Family::Failed;
        };
        let (addresses, ttl) = answer.addresses();
        if addresses.is_empty() {
            Family::Empty
        } else {
            Family::Found(addresses, ttl)
        }
    }
}

impl SecureDns {
    /// The system's addresses, or secure ones when it finds none.
    async fn system_first(&self, host: String) -> io::Result<Vec<SocketAddr>> {
        let failure = match (self.system)(host.clone()).await {
            Ok(addresses) if !addresses.is_empty() => return Ok(addresses),
            Ok(_) => io::Error::new(io::ErrorKind::NotFound, "no addresses"),
            Err(error) => error,
        };
        match self.secure(&host).await {
            Some(addresses) => Ok(sockets(addresses)),
            None => Err(failure),
        }
    }

    /// Secure addresses, or the system's when the secure lookup can't answer.
    async fn secure_first(&self, host: String) -> io::Result<Vec<SocketAddr>> {
        match self.secure(&host).await {
            Some(addresses) => Ok(sockets(addresses)),
            None => (self.system)(host).await,
        }
    }
}

fn sockets(addresses: Vec<IpAddr>) -> Vec<SocketAddr> {
    addresses
        .into_iter()
        .map(|address| SocketAddr::new(address, 0))
        .collect()
}

impl Resolve for SecureDns {
    fn resolve(&self, name: Name) -> Resolving {
        let dns = self.clone();
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let addresses = if dns.escalated(&host) {
                dns.secure_first(host).await?
            } else {
                dns.system_first(host).await?
            };
            let addresses: Addrs = Box::new(addresses.into_iter());
            Ok(addresses)
        })
    }
}

/// The JSON answer both resolvers give.
#[derive(Deserialize)]
pub(super) struct Answer {
    #[serde(rename = "Status")]
    status: u32,
    #[serde(rename = "Answer", default)]
    answer: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: u16,
    #[serde(rename = "TTL", default)]
    ttl: u64,
    data: String,
}

impl Answer {
    /// Address records only, skipping the CNAMEs that lead to them, with the shortest TTL
    /// kept between one and thirty minutes.
    pub(super) fn addresses(&self) -> (Vec<IpAddr>, Duration) {
        if self.status != 0 {
            return (Vec::new(), SHORTEST);
        }
        let mut ttl = LONGEST;
        let addresses = self
            .answer
            .iter()
            .filter(|record| record.kind == 1 || record.kind == 28)
            .filter_map(|record| {
                ttl = ttl.min(Duration::from_secs(record.ttl));
                record.data.parse::<IpAddr>().ok()
            })
            .filter(|address| !address.is_unspecified() && !address.is_loopback())
            .collect();
        (addresses, ttl.max(SHORTEST))
    }
}

#[cfg(test)]
mod tests;
