use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// How a fixture resolver answers one record type.
#[derive(Clone)]
pub(super) enum Reply {
    After(Duration, &'static str),
    Hang,
}

pub(super) const V4: &str = r#"{"Status":0,"Answer":[{"type":1,"TTL":300,"data":"203.0.113.7"}]}"#;
pub(super) const V6: &str = r#"{"Status":0,"Answer":[{"type":28,"TTL":300,"data":"2001:db8::7"}]}"#;
pub(super) const NONE: &str = r#"{"Status":0}"#;

/// A local DNS-over-HTTPS JSON endpoint (plain HTTP on loopback) that counts its requests.
pub(super) struct Fixture {
    pub url: String,
    pub a: Arc<AtomicUsize>,
    pub aaaa: Arc<AtomicUsize>,
    replies: Arc<Mutex<(Reply, Reply)>>,
}

impl Fixture {
    pub(super) async fn start(a: Reply, aaaa: Reply) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/dns-query", listener.local_addr().unwrap());
        let counts = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
        let (count_a, count_aaaa) = counts.clone();
        let replies = Arc::new(Mutex::new((a, aaaa)));
        let current = Arc::clone(&replies);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let current = Arc::clone(&current);
                let (count_a, count_aaaa) = (count_a.clone(), count_aaaa.clone());
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0; 1024];
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => request.extend_from_slice(&buffer[..read]),
                        }
                    }
                    let (a, aaaa) = current.lock().unwrap().clone();
                    let line = String::from_utf8_lossy(&request);
                    let line = line.lines().next().unwrap_or_default();
                    let reply = if line.contains("type=AAAA") {
                        count_aaaa.fetch_add(1, Ordering::SeqCst);
                        aaaa
                    } else {
                        count_a.fetch_add(1, Ordering::SeqCst);
                        a
                    };
                    let Reply::After(delay, body) = reply else {
                        std::future::pending::<()>().await;
                        return;
                    };
                    tokio::time::sleep(delay).await;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/dns-json\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        Self {
            url,
            a: counts.0,
            aaaa: counts.1,
            replies,
        }
    }

    /// Changes the answers from the next request on.
    fn now(&self, a: Reply, aaaa: Reply) {
        *self.replies.lock().unwrap() = (a, aaaa);
    }

    pub(super) fn requests(&self) -> usize {
        self.a.load(Ordering::SeqCst) + self.aaaa.load(Ordering::SeqCst)
    }
}

/// A port nothing listens on, so connections are refused at once.
pub(super) async fn refused() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/dns-query", listener.local_addr().unwrap());
    drop(listener);
    url
}

pub(super) const SYSTEM: &str = "198.51.100.9";

/// A system resolver that answers [`SYSTEM`] for every host and counts its calls.
pub(super) fn system(calls: Arc<AtomicUsize>) -> SystemLookup {
    Arc::new(move |_| {
        calls.fetch_add(1, Ordering::SeqCst);
        async { Ok(vec![SocketAddr::new(SYSTEM.parse().unwrap(), 0)]) }.boxed()
    })
}

pub(super) fn quick() -> Timing {
    Timing {
        query: Duration::from_millis(600),
        hedge: Duration::from_millis(200),
        grace: Duration::from_millis(50),
        budget: Duration::from_millis(800),
        down: Duration::from_secs(30),
        prefer: Duration::from_secs(30),
        escalate: Duration::from_secs(30),
        settle: Duration::ZERO,
    }
}

fn dns(resolvers: Vec<String>, timing: Timing, calls: Arc<AtomicUsize>) -> SecureDns {
    SecureDns::build(resolvers, timing, false, system(calls)).unwrap()
}

/// The secure lookup with the system behind it, as a host gets once escalated. Most tests
/// here are about the secure lookup itself.
async fn resolve(dns: &SecureDns, host: &str) -> Vec<IpAddr> {
    ips(dns.secure_first(host.to_owned()).await.unwrap())
}

/// What a connection to `host` is given: the system's answer first.
async fn lookup(dns: &SecureDns, host: &str) -> io::Result<Vec<IpAddr>> {
    Ok(dns
        .resolve(host.parse().unwrap())
        .await
        .map_err(|error| io::Error::other(error.to_string()))?
        .map(|address| address.ip())
        .collect())
}

fn ips(addresses: Vec<SocketAddr>) -> Vec<IpAddr> {
    addresses.into_iter().map(|address| address.ip()).collect()
}

/// A system resolver that fails every lookup, as one that hides a host does.
fn hidden(calls: Arc<AtomicUsize>) -> SystemLookup {
    Arc::new(move |_| {
        calls.fetch_add(1, Ordering::SeqCst);
        async { Err(io::Error::new(io::ErrorKind::NotFound, "hidden")) }.boxed()
    })
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[tokio::test]
#[ignore = "reaches the public resolvers"]
async fn a_live_host_resolves_securely() {
    let dns = SecureDns::new().unwrap();
    assert!(
        !dns.secure("aiostreams.elfhosted.com")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(dns.cached("aiostreams.elfhosted.com").is_some());
}

#[tokio::test]
async fn a_slow_aaaa_does_not_hold_back_a_usable_a_record() {
    let fixture = Fixture::start(
        Reply::After(Duration::ZERO, V4),
        Reply::After(Duration::from_secs(5), V6),
    )
    .await;
    let calls = Arc::default();
    let dns = dns(
        vec![fixture.url.clone()],
        Timing::default(),
        Arc::clone(&calls),
    );
    let started = Instant::now();
    assert_eq!(resolve(&dns, "addon.test").await, [ip("203.0.113.7")]);
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // Partial answers are kept only briefly, so the missing family is asked for again.
    let until = dns.lock().hosts["addon.test"].1;
    assert!(until <= Instant::now() + SHORTEST);
}

#[tokio::test]
async fn both_families_are_kept_when_both_answer_and_ipv6_alone_works() {
    let both = Fixture::start(
        Reply::After(Duration::ZERO, V4),
        Reply::After(Duration::from_millis(10), V6),
    )
    .await;
    let calls = Arc::default();
    let dns_both = dns(
        vec![both.url.clone()],
        Timing::default(),
        Arc::clone(&calls),
    );
    assert_eq!(
        resolve(&dns_both, "addon.test").await,
        [ip("203.0.113.7"), ip("2001:db8::7")]
    );
    let only_v6 = Fixture::start(
        Reply::After(Duration::ZERO, NONE),
        Reply::After(Duration::from_millis(10), V6),
    )
    .await;
    let dns_v6 = dns(
        vec![only_v6.url.clone()],
        Timing::default(),
        Arc::clone(&calls),
    );
    assert_eq!(resolve(&dns_v6, "addon.test").await, [ip("2001:db8::7")]);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn concurrent_lookups_share_one_request_per_family_and_then_the_cache() {
    let fixture = Fixture::start(
        Reply::After(Duration::from_millis(50), V4),
        Reply::After(Duration::from_millis(50), V6),
    )
    .await;
    let dns = dns(vec![fixture.url.clone()], Timing::default(), Arc::default());
    let answers = futures::future::join_all((0..10).map(|_| resolve(&dns, "addon.test"))).await;
    assert!(answers.iter().all(|answer| answer.len() == 2));
    resolve(&dns, "addon.test").await;
    assert_eq!(fixture.requests(), 2);
    assert!(dns.lock().running.is_empty());
}

#[tokio::test]
async fn a_caller_that_gives_up_leaves_the_lookup_to_finish_for_the_next() {
    let fixture = Fixture::start(
        Reply::After(Duration::from_millis(150), V4),
        Reply::After(Duration::from_millis(150), V6),
    )
    .await;
    let dns = dns(vec![fixture.url.clone()], Timing::default(), Arc::default());
    let abandoned = tokio::time::timeout(Duration::from_millis(20), resolve(&dns, "addon.test"));
    assert!(abandoned.await.is_err());
    assert_eq!(resolve(&dns, "addon.test").await.len(), 2);
    assert_eq!(fixture.requests(), 2);
}

#[tokio::test]
async fn a_hanging_resolver_hands_over_to_the_next_after_the_hedge() {
    let hanging = Fixture::start(Reply::Hang, Reply::Hang).await;
    let working = Fixture::start(
        Reply::After(Duration::ZERO, V4),
        Reply::After(Duration::ZERO, V6),
    )
    .await;
    let timing = quick();
    let dns = dns(
        vec![hanging.url.clone(), working.url.clone()],
        timing,
        Arc::default(),
    );
    let started = Instant::now();
    assert_eq!(resolve(&dns, "addon.test").await.len(), 2);
    let took = started.elapsed();
    assert!(took >= timing.hedge && took < timing.hedge + Duration::from_millis(300));
}

#[tokio::test]
async fn unreachable_resolvers_fall_back_to_the_system_at_once_and_stay_skipped() {
    let calls = Arc::new(AtomicUsize::new(0));
    let dns = dns(
        vec![refused().await, refused().await],
        Timing::default(),
        Arc::clone(&calls),
    );
    let started = Instant::now();
    assert_eq!(resolve(&dns, "addon.test").await, [ip(SYSTEM)]);
    // Windows retries a refused connection for about two seconds before giving up, even on
    // loopback; elsewhere the refusal is immediate.
    let refusal = if cfg!(windows) { 4 } else { 1 };
    assert!(started.elapsed() < Duration::from_secs(refusal));
    assert!(dns.lock().down_until.is_some());
    assert_eq!(resolve(&dns, "other.test").await, [ip(SYSTEM)]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn hanging_resolvers_fall_back_to_the_system_within_the_budget() {
    let first = Fixture::start(Reply::Hang, Reply::Hang).await;
    let second = Fixture::start(Reply::Hang, Reply::Hang).await;
    let timing = quick();
    let calls = Arc::new(AtomicUsize::new(0));
    let dns = dns(
        vec![first.url.clone(), second.url.clone()],
        timing,
        Arc::clone(&calls),
    );
    let started = Instant::now();
    assert_eq!(resolve(&dns, "addon.test").await, [ip(SYSTEM)]);
    let took = started.elapsed();
    assert!(took >= timing.budget.min(timing.hedge + timing.query));
    assert!(took < timing.budget + Duration::from_millis(300));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_host_without_secure_records_uses_the_system_resolver() {
    let fixture = Fixture::start(
        Reply::After(Duration::ZERO, NONE),
        Reply::After(Duration::ZERO, NONE),
    )
    .await;
    let calls = Arc::new(AtomicUsize::new(0));
    let dns = dns(
        vec![fixture.url.clone()],
        Timing::default(),
        Arc::clone(&calls),
    );
    assert_eq!(resolve(&dns, "addon.test").await, [ip(SYSTEM)]);
    // The resolver answered, so it isn't treated as down.
    assert!(dns.lock().down_until.is_none());
}

#[tokio::test]
async fn hosts_are_looked_up_by_the_system_first_and_never_ask_the_resolvers() {
    let fixture = Fixture::start(
        Reply::After(Duration::ZERO, V4),
        Reply::After(Duration::ZERO, NONE),
    )
    .await;
    let calls = Arc::new(AtomicUsize::new(0));
    let dns = dns(
        vec![fixture.url.clone()],
        Timing::default(),
        Arc::clone(&calls),
    );
    assert_eq!(lookup(&dns, "addon.test").await.unwrap(), [ip(SYSTEM)]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.requests(), 0);
}

#[tokio::test]
async fn a_host_the_system_hides_is_looked_up_securely() {
    let fixture = Fixture::start(
        Reply::After(Duration::ZERO, V4),
        Reply::After(Duration::ZERO, NONE),
    )
    .await;
    let calls = Arc::new(AtomicUsize::new(0));
    let dns = SecureDns::build(
        vec![fixture.url.clone()],
        Timing::default(),
        false,
        hidden(Arc::clone(&calls)),
    )
    .unwrap();
    assert_eq!(
        lookup(&dns, "addon.test").await.unwrap(),
        [ip("203.0.113.7")]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Nobody finds it: the system's own failure is what the connection reports.
    fixture.now(
        Reply::After(Duration::ZERO, NONE),
        Reply::After(Duration::ZERO, NONE),
    );
    let error = lookup(&dns, "other.test").await.unwrap_err();
    assert!(error.to_string().contains("hidden"), "{error}");
}

#[tokio::test]
async fn a_failed_connection_switches_the_host_to_the_secure_lookup_and_back() {
    let fixture = Fixture::start(
        Reply::After(Duration::ZERO, V4),
        Reply::After(Duration::ZERO, NONE),
    )
    .await;
    let calls = Arc::new(AtomicUsize::new(0));
    let timing = Timing {
        settle: Duration::ZERO,
        ..Timing::default()
    };
    let dns = dns(vec![fixture.url.clone()], timing, Arc::clone(&calls));
    assert_eq!(lookup(&dns, "addon.test").await.unwrap(), [ip(SYSTEM)]);
    // The system's address failed: the next connection gets the secure one.
    dns.connect_failed("addon.test");
    assert_eq!(
        lookup(&dns, "addon.test").await.unwrap(),
        [ip("203.0.113.7")]
    );
    assert_eq!(
        lookup(&dns, "addon.test").await.unwrap(),
        [ip("203.0.113.7")]
    );
    assert_eq!(fixture.requests(), 2, "the second is served from the cache");
    // That failed too: back to the system, and the secure answer is forgotten.
    dns.connect_failed("addon.test");
    assert_eq!(lookup(&dns, "addon.test").await.unwrap(), [ip(SYSTEM)]);
    assert!(dns.cached("addon.test").is_none());
    // An escalation runs out on its own.
    dns.connect_failed("addon.test");
    dns.lock()
        .escalated
        .insert("addon.test".into(), Instant::now());
    assert_eq!(lookup(&dns, "addon.test").await.unwrap(), [ip(SYSTEM)]);
    // Other hosts are unaffected.
    assert_eq!(lookup(&dns, "other.test").await.unwrap(), [ip(SYSTEM)]);
}

#[tokio::test]
async fn failures_from_connections_opened_before_a_switch_do_not_undo_it() {
    let fixture = Fixture::start(
        Reply::After(Duration::ZERO, V4),
        Reply::After(Duration::ZERO, NONE),
    )
    .await;
    let calls = Arc::new(AtomicUsize::new(0));
    let dns = dns(
        vec![fixture.url.clone()],
        Timing::default(),
        Arc::clone(&calls),
    );
    // Three catalogs from one addon fail together on the system's address.
    for _ in 0..3 {
        dns.connect_failed("addon.test");
    }
    assert_eq!(
        lookup(&dns, "addon.test").await.unwrap(),
        [ip("203.0.113.7")]
    );
    // Once they have settled, a new failure switches it back.
    dns.lock().switched.insert(
        "addon.test".into(),
        Instant::now() - Timing::default().settle,
    );
    dns.connect_failed("addon.test");
    assert_eq!(lookup(&dns, "addon.test").await.unwrap(), [ip(SYSTEM)]);
}

const GARBAGE: &str = "not dns";

fn ok() -> (Reply, Reply) {
    let now = Duration::ZERO;
    (Reply::After(now, V4), Reply::After(now, V6))
}

fn both(body: &'static str) -> (Reply, Reply) {
    let reply = Reply::After(Duration::ZERO, body);
    (reply.clone(), reply)
}

fn hang() -> (Reply, Reply) {
    (Reply::Hang, Reply::Hang)
}

/// Two fixture resolvers behind one client. A lookup is told apart by which of them it asked,
/// not by how long it took.
struct Pair {
    first: Fixture,
    second: Fixture,
    system: Arc<AtomicUsize>,
    dns: SecureDns,
}

impl Pair {
    async fn new(first: (Reply, Reply), second: (Reply, Reply)) -> Self {
        let first = Fixture::start(first.0, first.1).await;
        let second = Fixture::start(second.0, second.1).await;
        let system = Arc::new(AtomicUsize::new(0));
        let urls = vec![first.url.clone(), second.url.clone()];
        Self {
            dns: dns(urls, quick(), Arc::clone(&system)),
            first,
            second,
            system,
        }
    }

    /// Looks up `host` and returns the questions the first and second resolver got for it.
    async fn asked(&self, host: &str) -> (usize, usize) {
        let before = (self.first.requests(), self.second.requests());
        resolve(&self.dns, host).await;
        (
            self.first.requests() - before.0,
            self.second.requests() - before.1,
        )
    }

    fn preferred(&self) -> Option<usize> {
        self.dns.lock().preferred.map(|p| p.resolver)
    }

    /// Runs the preference out, as if [`Timing::prefer`] had passed.
    fn expire(&self) {
        let mut cache = self.dns.lock();
        cache.preferred.as_mut().unwrap().until = Instant::now();
    }
}

#[tokio::test]
async fn the_next_host_skips_a_resolver_that_hung_or_failed() {
    for trouble in [hang(), both(GARBAGE)] {
        let pair = Pair::new(trouble, ok()).await;
        assert_eq!(pair.asked("one.test").await, (2, 2));
        assert_eq!(pair.preferred(), Some(1));
        for host in ["two.test", "three.test"] {
            assert_eq!(pair.asked(host).await, (0, 2), "{host}");
        }
        assert_eq!(pair.system.load(Ordering::SeqCst), 0);
    }
    // Refused connections count the same.
    let second = Fixture::start(ok().0, ok().1).await;
    let urls = vec![refused().await, second.url.clone()];
    let dns = dns(urls, quick(), Arc::default());
    assert_eq!(resolve(&dns, "one.test").await.len(), 2);
    assert_eq!(dns.lock().preferred.map(|p| p.resolver), Some(1));
}

#[tokio::test]
async fn healthy_resolvers_never_bring_in_the_second_one() {
    let pair = Pair::new(ok(), ok()).await;
    for host in ["one.test", "two.test", "three.test"] {
        assert_eq!(pair.asked(host).await, (2, 0), "{host}");
    }
    assert_eq!(pair.preferred(), None);
}

#[tokio::test]
async fn a_negative_answer_does_not_move_later_hosts_to_the_second_resolver() {
    let blocked = r#"{"Status":0,"Answer":[{"type":1,"TTL":5,"data":"0.0.0.0"}]}"#;
    for negative in [NONE, r#"{"Status":3}"#, blocked] {
        let pair = Pair::new(both(negative), ok()).await;
        assert_eq!(pair.asked("one.test").await, (2, 2));
        assert_eq!(pair.preferred(), None);
        assert_eq!(pair.asked("two.test").await.0, 2);
    }
    // Nor does a fallback earn the place with one.
    let pair = Pair::new(both(GARBAGE), both(NONE)).await;
    assert_eq!(pair.asked("one.test").await, (2, 2));
    assert_eq!(pair.preferred(), None);
    assert_eq!(pair.system.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_negative_answer_from_the_preferred_resolver_keeps_its_place() {
    let pair = Pair::new(both(GARBAGE), ok()).await;
    pair.asked("one.test").await;
    pair.second.now(both(NONE).0, both(NONE).1);
    assert_eq!(pair.asked("absent.test").await, (2, 2));
    assert_eq!(pair.preferred(), Some(1));
    // Also when that host happened to be the one trying the first resolver again.
    pair.expire();
    pair.asked("missing.test").await;
    assert_eq!(pair.preferred(), Some(1));
}

#[tokio::test]
async fn an_expired_preference_tries_the_first_resolver_once() {
    let pair = Pair::new(hang(), ok()).await;
    pair.asked("one.test").await;
    pair.expire();
    // Still hanging: one host pays for finding out, and the preference is renewed at once, so
    // a host looked up meanwhile stays on the working resolver.
    let retry = tokio::spawn({
        let dns = pair.dns.clone();
        async move { resolve(&dns, "two.test").await }
    });
    while pair.first.requests() < 4 {
        tokio::task::yield_now().await;
    }
    assert_eq!(pair.asked("three.test").await.0, 0);
    assert_eq!(retry.await.unwrap().len(), 2);
    assert_eq!(pair.first.requests(), 4);
    assert_eq!(pair.asked("four.test").await, (0, 2));
    // Recovered: the next retry goes back to the original order.
    pair.first.now(ok().0, ok().1);
    assert_eq!(pair.asked("five.test").await, (0, 2));
    pair.expire();
    assert_eq!(pair.asked("six.test").await, (2, 0));
    assert_eq!(pair.preferred(), None);
    assert_eq!(pair.asked("seven.test").await, (2, 0));
}

#[tokio::test]
async fn a_preferred_resolver_that_hangs_or_fails_loses_its_place_at_once() {
    for trouble in [hang(), both(GARBAGE)] {
        let pair = Pair::new(both(GARBAGE), ok()).await;
        pair.asked("one.test").await;
        assert_eq!(pair.preferred(), Some(1));
        pair.first.now(ok().0, ok().1);
        pair.second.now(trouble.0, trouble.1);
        assert_eq!(pair.asked("two.test").await, (2, 2));
        assert_eq!(pair.preferred(), None);
        assert_eq!(pair.asked("three.test").await, (2, 0));
        assert_eq!(pair.system.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn losing_both_resolvers_keeps_the_budget_and_forgets_the_preference() {
    let pair = Pair::new(hang(), ok()).await;
    pair.asked("one.test").await;
    pair.second.now(Reply::Hang, Reply::Hang);
    let started = Instant::now();
    assert_eq!(resolve(&pair.dns, "two.test").await, [ip(SYSTEM)]);
    assert!(started.elapsed() < quick().budget + Duration::from_millis(300));
    assert_eq!(pair.preferred(), None);
    assert!(pair.dns.lock().down_until.is_some());
    assert_eq!(pair.asked("three.test").await, (0, 0));
}

#[tokio::test]
async fn callers_for_one_host_still_share_the_preferred_resolvers_answer() {
    let pair = Pair::new(hang(), ok()).await;
    pair.asked("one.test").await;
    let answers = futures::future::join_all((0..10).map(|_| resolve(&pair.dns, "two.test"))).await;
    assert!(answers.iter().all(|answer| answer.len() == 2));
    assert_eq!((pair.first.requests(), pair.second.requests()), (2, 4));
}

#[test]
fn a_lookup_from_before_a_change_teaches_nothing() {
    let (now, prefer) = (Instant::now(), Duration::from_secs(60));
    let mut cache = Cache::default();
    let timing = Timing {
        prefer,
        ..Default::default()
    };
    // Three lookups start together and stall; only the first to end sets the preference.
    let early = cache.route(now, prefer);
    cache.learn(early, Showed::StoodIn(1), now, &timing);
    let set = cache.preferred;
    cache.learn(early, Showed::StoodIn(1), now + prefer, &timing);
    assert_eq!(cache.preferred, set, "not prolonged");
    cache.learn(early, Showed::Answered, now, &timing);
    assert_eq!(cache.preferred, set, "not undone");
    // While one lookup retries the first resolver, the others stay where they were.
    let follower = cache.route(now, prefer);
    assert_eq!(follower.first, 1);
    let retry = cache.route(now + prefer, prefer);
    assert_eq!(retry.first, 0);
    assert_eq!(cache.route(now + prefer, prefer).first, 1);
    cache.learn(follower, Showed::Nothing, now, &timing);
    assert_eq!(cache.preferred.unwrap().until, now + prefer * 2);
    assert!(
        cache.down_until.is_none(),
        "late timeout bypassed secure DNS"
    );
    cache.learn(retry, Showed::Answered, now + prefer, &timing);
    assert_eq!(cache.preferred, None);
    // A late answer from the original burst must not re-promote the fallback.
    cache.learn(early, Showed::StoodIn(1), now + prefer, &timing);
    assert_eq!(cache.preferred, None);
}

#[test]
fn the_cache_never_holds_more_than_its_bound() {
    let dns = SecureDns::build(vec![], Timing::default(), false, system(Arc::default())).unwrap();
    let later = Instant::now() + LONGEST;
    for index in 0..MAX_HOSTS + 50 {
        dns.lock()
            .insert(&format!("host{index}.test"), vec![ip("203.0.113.7")], later);
    }
    assert_eq!(dns.lock().hosts.len(), MAX_HOSTS);
}

#[test]
fn keeps_addresses_and_skips_the_cname_chain() {
    let answer: Answer = serde_json::from_str(
        r#"{"Status":0,"Answer":[
            {"name":"a.example","type":5,"TTL":300,"data":"b.example."},
            {"name":"b.example","type":1,"TTL":120,"data":"203.0.113.7"},
            {"name":"b.example","type":28,"TTL":600,"data":"2001:db8::7"}
        ]}"#,
    )
    .unwrap();
    let (addresses, ttl) = answer.addresses();
    assert_eq!(addresses, [ip("203.0.113.7"), ip("2001:db8::7")]);
    assert_eq!(ttl, Duration::from_secs(120));
}

#[test]
fn a_failed_or_sinkholed_answer_gives_nothing() {
    let failed: Answer = serde_json::from_str(r#"{"Status":3}"#).unwrap();
    assert!(failed.addresses().0.is_empty());
    let sinkhole: Answer =
        serde_json::from_str(r#"{"Status":0,"Answer":[{"type":1,"TTL":5,"data":"0.0.0.0"}]}"#)
            .unwrap();
    let (addresses, ttl) = sinkhole.addresses();
    assert!(addresses.is_empty());
    assert_eq!(ttl, SHORTEST);
}

/// The lookup this module replaced: each resolver in turn, A then AAAA, every request
/// awaited, a cache of answers but no shared work. Kept only to measure against.
async fn sequential(dns: &SecureDns, host: &str) -> Vec<IpAddr> {
    if let Some(addresses) = dns.cached(host) {
        return addresses;
    }
    for resolver in dns.resolvers.iter() {
        let mut found = Vec::new();
        for kind in ["A", "AAAA"] {
            if let Family::Found(addresses, _) = dns.query(resolver, host, kind).await {
                found.extend(addresses);
            }
        }
        if !found.is_empty() {
            dns.lock()
                .insert(host, found.clone(), Instant::now() + SHORTEST);
            return found;
        }
    }
    (dns.system)(host.to_owned())
        .await
        .unwrap()
        .into_iter()
        .map(|address| address.ip())
        .collect()
}

/// Prints cold, warm, slow-family and failure timings for the sequential and the current
/// lookup against loopback fixtures, with the default timing. Run with
/// `cargo test -p panorama-core --lib dns::tests::compare -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "benchmark; prints a table"]
async fn compare_sequential_and_overlapping_lookups() {
    const RTT: Duration = Duration::from_millis(30);
    const CONNECT: Duration = super::CONNECT;
    let ok = || Reply::After(RTT, V4);
    let ok6 = || Reply::After(RTT, V6);
    let cases: Vec<(&str, Vec<(Reply, Reply)>)> = vec![
        ("both families answer", vec![(ok(), ok6())]),
        (
            "AAAA answers after 2.5 s",
            vec![(ok(), Reply::After(Duration::from_millis(2500), V6))],
        ),
        ("AAAA never answers", vec![(ok(), Reply::Hang)]),
        (
            "first resolver hangs",
            vec![(Reply::Hang, Reply::Hang), (ok(), ok6())],
        ),
        (
            "both resolvers hang",
            vec![(Reply::Hang, Reply::Hang), (Reply::Hang, Reply::Hang)],
        ),
    ];
    println!(
        "| case | lookup | first address (ms) | DoH requests | system calls | budget left (s) |"
    );
    println!("|---|---|---|---|---|---|");
    for (name, resolvers) in cases {
        for current in [false, true] {
            let mut fixtures = Vec::new();
            for (a, aaaa) in resolvers.clone() {
                fixtures.push(Fixture::start(a, aaaa).await);
            }
            let calls = Arc::new(AtomicUsize::new(0));
            let dns = dns(
                fixtures.iter().map(|f| f.url.clone()).collect(),
                Timing::default(),
                Arc::clone(&calls),
            );
            let started = Instant::now();
            let found = if current {
                resolve(&dns, "addon.test").await
            } else {
                sequential(&dns, "addon.test").await
            };
            let took = started.elapsed();
            assert!(!found.is_empty());
            let requests: usize = fixtures.iter().map(Fixture::requests).sum();
            println!(
                "| {name} | {} | {} | {requests} | {} | {:.1} |",
                if current { "overlapping" } else { "sequential" },
                took.as_millis(),
                calls.load(Ordering::SeqCst),
                CONNECT.saturating_sub(took).as_secs_f64(),
            );
        }
    }
    for current in [false, true] {
        let fixture = Fixture::start(ok(), ok6()).await;
        let dns = dns(vec![fixture.url.clone()], Timing::default(), Arc::default());
        let started = Instant::now();
        futures::future::join_all((0..10).map(|_| async {
            if current {
                resolve(&dns, "addon.test").await
            } else {
                sequential(&dns, "addon.test").await
            }
        }))
        .await;
        let cold = started.elapsed();
        let started = Instant::now();
        if current {
            resolve(&dns, "addon.test").await
        } else {
            sequential(&dns, "addon.test").await
        };
        println!(
            "| 10 concurrent cold, then 1 warm | {} | {} cold, {} warm | {} | 0 | – |",
            if current { "overlapping" } else { "sequential" },
            cold.as_millis(),
            started.elapsed().as_millis(),
            fixture.requests(),
        );
    }
}

mod properties {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    #[derive(Clone, Debug)]
    struct Line {
        kind: u16,
        ttl: u64,
        data: String,
    }

    /// Address data as a resolver could write it, loopback and unspecified forms included.
    fn data() -> impl Strategy<Value = String> {
        prop_oneof![
            (any::<u8>(), any::<u8>()).prop_map(|(a, b)| format!("127.{a}.{b}.1")),
            prop::sample::select(vec!["0.0.0.0", "::1", "::", "0:0:0:0:0:0:0:1"])
                .prop_map(str::to_owned),
            prop::sample::select(vec![
                "::ffff:127.0.0.1",
                "::ffff:0.0.0.0",
                "::ffff:203.0.113.7",
            ])
            .prop_map(str::to_owned),
            any::<[u8; 4]>().prop_map(|octets| IpAddr::from(octets).to_string()),
            any::<[u8; 16]>().prop_map(|octets| IpAddr::from(octets).to_string()),
            "[a-z]{1,6}\\.example\\.",
            "[0-9.:]{0,12}",
        ]
    }

    fn lines() -> impl Strategy<Value = Vec<Line>> {
        let kind = prop_oneof![
            3 => Just(1u16),
            3 => Just(28u16),
            1 => Just(5u16),
            1 => any::<u16>(),
        ];
        let ttl = prop_oneof![0u64..4000, any::<u64>()];
        prop::collection::vec(
            (kind, ttl, data()).prop_map(|(kind, ttl, data)| Line { kind, ttl, data }),
            0..8,
        )
    }

    fn status() -> impl Strategy<Value = u32> {
        prop_oneof![4 => Just(0u32), 1 => 1u32..24]
    }

    fn answer(status: u32, lines: &[Line]) -> Answer {
        let records = lines
            .iter()
            .map(|line| json!({"type": line.kind, "TTL": line.ttl, "data": line.data}))
            .collect::<Vec<_>>();
        serde_json::from_value(json!({"Status": status, "Answer": records})).unwrap()
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Guards a sinkholed or odd resolver answer handing out an address that leads back to
        /// this computer or its link, a name, or a lifetime out of bounds (576fac631).
        #[test]
        fn a_secure_answer_gives_only_the_address_records_that_lead_elsewhere(
            status in status(),
            lines in lines(),
        ) {
            let (addresses, ttl) = answer(status, &lines).addresses();
            let expected = lines
                .iter()
                .filter(|line| status == 0 && matches!(line.kind, 1 | 28))
                .filter_map(|line| line.data.parse::<IpAddr>().ok())
                .filter(|address| !crate::destination::forbidden_address(*address))
                .collect::<Vec<_>>();
            prop_assert_eq!(addresses, expected);
            prop_assert!((SHORTEST..=LONGEST).contains(&ttl), "{:?}", ttl);
        }
    }

    #[test]
    fn a_mapped_loopback_record_is_dropped_like_a_plain_one() {
        let mapped = |data: &str| Line {
            kind: 28,
            ttl: 300,
            data: data.to_owned(),
        };
        let lines = [mapped("::ffff:127.0.0.1"), mapped("::ffff:0.0.0.0")];
        assert_eq!(answer(0, &lines).addresses().0, Vec::<IpAddr>::new());
    }
}

mod safe {
    use super::*;
    use crate::destination::is_forbidden;

    fn at(address: &str) -> SocketAddr {
        SocketAddr::new(ip(address), 0)
    }

    /// Production's lookup, with a system that says `system` and a fixture secure resolver.
    async fn dns(system: SystemLookup, secure: &'static str) -> (SafeDns, Fixture) {
        let (a, aaaa) = (both(secure).0, both(NONE).1);
        let fixture = Fixture::start(a, aaaa).await;
        let timing = Timing {
            settle: Duration::ZERO,
            ..Timing::default()
        };
        let resolvers = vec![fixture.url.clone()];
        let secure = SecureDns::build(resolvers, timing, false, Arc::clone(&system)).unwrap();
        let dns = SafeDns {
            system,
            suspects: secure.suspects.clone(),
            secure: Some(secure),
        };
        (dns, fixture)
    }

    fn says(addresses: &'static [&'static str]) -> SystemLookup {
        Arc::new(move |_| async move { Ok(addresses.iter().map(|a| at(a)).collect()) }.boxed())
    }

    async fn found(dns: &SafeDns, host: &str) -> Result<Vec<IpAddr>, bool> {
        match dns.resolve(host.parse().unwrap()).await {
            Ok(addresses) => Ok(addresses.map(|address| address.ip()).collect()),
            Err(error) => Err(is_forbidden(error.as_ref())),
        }
    }

    const LOOPBACK: &str = r#"{"Status":0,"Answer":[{"type":1,"TTL":300,"data":"127.0.0.1"},{"type":28,"TTL":300,"data":"::1"}]}"#;
    const MIXED: &str = r#"{"Status":0,"Answer":[{"type":1,"TTL":300,"data":"169.254.169.254"},{"type":1,"TTL":300,"data":"203.0.113.7"}]}"#;

    #[tokio::test]
    async fn the_systems_forbidden_addresses_are_dropped_and_none_left_is_refused() {
        let (mixed, _fixture) = dns(
            says(&[
                "127.0.0.1",
                "::ffff:127.4.5.6",
                "169.254.169.254",
                "fe80::1",
                "10.0.0.1",
            ]),
            V4,
        )
        .await;
        assert!(!mixed.suspects("film.test"));
        assert_eq!(found(&mixed, "film.test").await, Ok(vec![ip("10.0.0.1")]));
        assert!(mixed.suspects("film.test") && !mixed.suspects("other.test"));
        let (only, fixture) = dns(says(&["127.0.0.1", "0.0.0.0", "::1"]), V4).await;
        assert_eq!(found(&only, "film.test").await, Err(true));
        assert_eq!(fixture.requests(), 0, "a refusal is final");
        assert!(safe(vec![]).is_err_and(|error| is_forbidden(&error)));
    }

    #[tokio::test]
    async fn secure_answers_are_filtered_too() {
        let calls = Arc::default();
        let (only, _fixture) = dns(hidden(Arc::clone(&calls)), LOOPBACK).await;
        assert_eq!(found(&only, "film.test").await, Err(true));
        let (mixed, _fixture) = dns(hidden(calls), MIXED).await;
        assert_eq!(
            found(&mixed, "film.test").await,
            Ok(vec![ip("203.0.113.7")])
        );
        assert!(mixed.suspects("film.test"));
        // The same once a failed connection has put the secure lookup first.
        let (escalated, _fixture) = dns(says(&["198.51.100.9"]), LOOPBACK).await;
        assert_eq!(
            found(&escalated, "film.test").await,
            Ok(vec![ip("198.51.100.9")])
        );
        escalated.connect_failed("film.test");
        assert_eq!(found(&escalated, "film.test").await, Err(true));
    }

    #[tokio::test]
    async fn a_host_nobody_finds_is_a_failure_and_not_a_refusal() {
        let (dns, _fixture) = dns(hidden(Arc::default()), NONE).await;
        assert_eq!(found(&dns, "film.test").await, Err(false));
    }

    #[tokio::test]
    async fn a_failed_connection_brings_in_the_secure_lookup() {
        let (dns, _fixture) = dns(says(&["198.51.100.9"]), V4).await;
        dns.connect_failed("film.test");
        assert_eq!(found(&dns, "film.test").await, Ok(vec![ip("203.0.113.7")]));
    }

    #[tokio::test]
    async fn local_names_are_never_told_to_the_public_resolvers() {
        let (dns, fixture) = dns(hidden(Arc::default()), V4).await;
        for host in ["nas", "localhost", "app.localhost", "nas.local", "nas.lan"] {
            dns.connect_failed(host);
            assert_eq!(found(&dns, host).await, Err(false));
        }
        assert_eq!(fixture.requests(), 0);
    }

    #[test]
    fn filling_the_suspect_tracker_fails_closed_until_it_expires() {
        let suspects = Suspects::default();
        suspects.add("first.example");
        for index in 0..MAX_HOSTS {
            suspects.add(&format!("fill-{index}.example"));
        }
        assert!(suspects.has("first.example"));
        assert!(suspects.has("unseen.example"));
        assert_eq!(suspects.lock().hosts.len(), MAX_HOSTS);

        // Once the overflow window and expired hosts pass, normal lookups resume.
        let past = Instant::now() - Duration::from_secs(1);
        {
            let mut state = suspects.lock();
            state.overflow_until = Some(past);
            for until in state.hosts.values_mut() {
                *until = past;
            }
        }
        assert!(!suspects.has("first.example"));
        assert!(!suspects.has("unseen.example"));
        suspects.add("fresh.example");
        assert!(suspects.has("fresh.example"));
        assert!(!suspects.has("unseen.example"));
    }
}
