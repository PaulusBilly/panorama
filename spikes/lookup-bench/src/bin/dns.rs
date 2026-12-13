//! Times the current secure resolver and Hickory against the same loopback fixtures.
//! Usage: `dns <samples.csv> [quick] [variant=<name>] [case=<text>]`. Panics if the current resolver misses its contract or
//! any client returns an address no fixture gave; prints every other outcome.
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use futures::{FutureExt, future::join_all};
use lookup_bench::{
    doh::{Answer, Fixture, Identity, Reply, Script, refused, v4, v6},
    hickory::{Hickory, Setup},
    stats::{Counting, Log, live, ms},
    stremio::dns::access::{Current, System},
};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The app's whole connection limit, which the lookup shares.
const CONNECT: Duration = Duration::from_secs(15);
const RTT: Duration = Duration::from_millis(30);
const SYSTEM: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9));
const FIRST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const SECOND: IpAddr = IpAddr::V6(Ipv6Addr::LOCALHOST);

/// Built with `reqwest-http2`, only the current resolver runs, and only where HTTP/2 matters.
const HTTP2: bool = cfg!(feature = "reqwest-http2");
const VARIANTS: &[&str] = if HTTP2 {
    &["current over HTTP/2"]
} else {
    &[
        "current",
        "hickory-default",
        "hickory-tuned",
        "hickory+policy",
        "hickory+policy serial",
    ]
};

#[derive(Clone)]
enum Client {
    Current(Current),
    Hickory(Box<Hickory>),
}

impl Client {
    fn new(variant: &str, resolvers: &[SocketAddr], root: Option<&[u8]>, system: System) -> Self {
        let setup = match variant {
            "current" | "current over HTTP/2" => {
                let urls = resolvers.iter().map(|a| format!("https://{a}/dns-query"));
                return Self::Current(Current::new(urls.collect(), root, system));
            }
            "hickory-default" => Setup::Default,
            "hickory-tuned" => Setup::Tuned,
            "hickory+policy" => Setup::Policy,
            _ => Setup::Serial,
        };
        Self::Hickory(Box::new(Hickory::new(setup, resolvers, root, system)))
    }

    async fn resolve(&self, host: &str) -> Option<Vec<IpAddr>> {
        match self {
            Self::Current(dns) => dns.resolve(host).await,
            Self::Hickory(dns) => dns.resolve(host).await,
        }
    }
}

/// What a lookup came back with.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Outcome {
    Both,
    V4,
    V6,
    System,
    /// Nothing within the app's 15 s connection limit.
    Deadline,
    /// The loopback address a filtering resolver gave.
    Sinkhole,
}

async fn lookup(client: &Client, host: &str) -> (Outcome, Duration) {
    let started = Instant::now();
    let found = tokio::time::timeout(CONNECT, client.resolve(host)).await;
    let took = started.elapsed();
    let mut found = match found {
        Ok(found) => found.expect("the system stub never fails"),
        Err(_) => return (Outcome::Deadline, took),
    };
    found.sort();
    let (v4, v6) = (v4(host), v6(host));
    let outcome = if found == [v4, v6] {
        Outcome::Both
    } else if found == [v4] {
        Outcome::V4
    } else if found == [v6] {
        Outcome::V6
    } else if found == [SYSTEM] {
        Outcome::System
    } else if !found.is_empty() && found.iter().all(IpAddr::is_loopback) {
        Outcome::Sinkhole
    } else {
        panic!("{host} resolved to {found:?}")
    };
    (outcome, took)
}

struct Bench {
    log: Log,
    identity: Arc<Identity>,
    /// Fixtures run on their own runtime, away from the code being timed.
    server: tokio::runtime::Handle,
    quick: bool,
    /// Only this variant, and only cases whose name contains this text.
    variant: Option<String>,
    case: Option<String>,
}

/// One fresh client with fresh fixtures.
struct Setting {
    client: Client,
    fixtures: Vec<Fixture>,
    system: Arc<AtomicUsize>,
}

impl Setting {
    fn questions(&self) -> usize {
        self.fixtures.iter().map(Fixture::questions).sum()
    }
    fn handshakes(&self) -> usize {
        let counts = self
            .fixtures
            .iter()
            .map(|f| f.counts.handshakes.load(SeqCst));
        counts.sum()
    }
}

impl Bench {
    /// `None` is a resolver that refuses connections.
    async fn set(&self, variant: &str, scripts: &[Option<Script>], trusted: bool) -> Setting {
        let (mut fixtures, mut addresses) = (vec![], vec![]);
        for (script, ip) in scripts.iter().zip([FIRST, SECOND]) {
            let Some(script) = script else {
                addresses.push(refused(ip).await);
                continue;
            };
            let (identity, script) = (Arc::clone(&self.identity), *script);
            let start = async move { Fixture::start(ip, &identity, script).await };
            let fixture = self.server.spawn(start).await.unwrap();
            addresses.push(fixture.address);
            fixtures.push(fixture);
        }
        let system = Arc::<AtomicUsize>::default();
        let calls = Arc::clone(&system);
        let stub: System = Arc::new(move |_| {
            calls.fetch_add(1, SeqCst);
            async { Ok(vec![SocketAddr::new(SYSTEM, 0)]) }.boxed()
        });
        let root = trusted.then_some(self.identity.certificate.as_slice());
        let client = Client::new(variant, &addresses, root, stub);
        Setting {
            client,
            fixtures,
            system,
        }
    }

    fn times(&self, full: usize) -> usize {
        if self.quick { 1 } else { full }
    }

    /// What to measure in `case`: nothing when the arguments leave it out.
    fn variants(&self, case: &str) -> Vec<&'static str> {
        let wanted = |only: &Option<String>, name: &str, exact: bool| {
            only.as_deref()
                .is_none_or(|only| only == name || (!exact && name.contains(only)))
        };
        if !wanted(&self.case, case, false) {
            return vec![];
        }
        let variants = VARIANTS.iter().copied();
        variants
            .filter(|variant| wanted(&self.variant, variant, true))
            .collect()
    }

    /// Cold lookups, each with a fresh client, then a second host with that same client.
    async fn failure(
        &mut self,
        case: &str,
        times: usize,
        scripts: &[Option<Script>],
        trusted: bool,
        contract: Outcome,
    ) {
        for variant in self.variants(case) {
            let mut outcomes = BTreeMap::<Outcome, usize>::new();
            for _ in 0..self.times(times) {
                let set = self.set(variant, scripts, trusted).await;
                let (outcome, took) = lookup(&set.client, "h1.test").await;
                *outcomes.entry(outcome).or_default() += 1;
                if variant == "current" {
                    assert_eq!(outcome, contract, "{case}");
                }
                self.check_format(variant, &set);
                let mut add = |metric: &str, value| self.log.add(case, variant, metric, value);
                add("first host (ms)", ms(took));
                add("questions", set.questions() as f64);
                add("system calls", set.system.load(SeqCst) as f64);
                let before = set.questions();
                let (_, took) = lookup(&set.client, "h2.test").await;
                self.log.add(case, variant, "second host (ms)", ms(took));
                let asked = (set.questions() - before) as f64;
                self.log
                    .add(case, variant, "questions for the second host", asked);
            }
            println!("{case} | {variant} | {outcomes:?}");
            for (outcome, count) in outcomes {
                let metric = format!("outcome {outcome:?}");
                self.log.add(case, variant, &metric, count as f64);
            }
        }
    }

    /// The current resolver asks only in JSON, Hickory only in DNS messages.
    fn check_format(&self, variant: &str, set: &Setting) {
        let json = set.fixtures.iter().map(|f| f.counts.json.load(SeqCst));
        let expected = if variant.starts_with("current") {
            set.questions()
        } else {
            0
        };
        assert_eq!(json.sum::<usize>(), expected);
    }

    /// Cold, next host over the open connection, then warm, for healthy resolvers.
    async fn healthy(&mut self, case: &str, script: Script, warm: bool) {
        for variant in self.variants(case) {
            for _ in 0..self.times(30) {
                let set = self.set(variant, &[Some(script), Some(script)], true).await;
                for metric in ["cold (ms)", "next host (ms)"] {
                    let host = if metric == "cold (ms)" {
                        "h1.test"
                    } else {
                        "h2.test"
                    };
                    let (outcome, took) = lookup(&set.client, host).await;
                    assert_eq!(outcome, Outcome::Both);
                    self.log.add(case, variant, metric, ms(took));
                }
                // Hickory's parallel questions to the second resolver may still be arriving.
                tokio::time::sleep(Duration::from_millis(100)).await;
                self.check_format(variant, &set);
                let (questions, handshakes) = (set.questions(), set.handshakes());
                let mut add = |metric: &str, value| self.log.add(case, variant, metric, value);
                add("questions for 2 hosts", questions as f64);
                add("TLS connections", handshakes as f64);
                if warm {
                    // Batches of 100: one lookup is too close to the clock's resolution.
                    for _ in 0..50 {
                        let started = Instant::now();
                        for _ in 0..100 {
                            let found = set.client.resolve("h1.test").await.unwrap();
                            assert_eq!(std::hint::black_box(found).len(), 2);
                        }
                        add("warm hit (us)", ms(started.elapsed()) * 10.0);
                    }
                    assert_eq!(set.questions(), questions);
                }
                assert_eq!(set.system.load(SeqCst), 0);
            }
        }
    }

    async fn concurrent(&mut self, case: &str, callers: usize, hosts: usize) {
        let script = answering(Duration::ZERO);
        for variant in self.variants(case) {
            for _ in 0..self.times(20) {
                let set = self.set(variant, &[Some(script), Some(script)], true).await;
                let started = Instant::now();
                let found = join_all((0..callers).map(|caller| {
                    let client = set.client.clone();
                    tokio::spawn(async move {
                        lookup(&client, &format!("h{}.test", caller % hosts)).await
                    })
                }))
                .await;
                let took = started.elapsed();
                for found in found {
                    let (outcome, took) = found.unwrap();
                    assert_eq!(outcome, Outcome::Both, "{case} {variant}");
                    self.log.add(case, variant, "each caller (ms)", ms(took));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                let mut add = |metric: &str, value| self.log.add(case, variant, metric, value);
                add("all callers (ms)", ms(took));
                add("questions", set.questions() as f64);
                add("TLS connections", set.handshakes() as f64);
            }
        }
    }

    /// The first caller gives up halfway; another asks for the same host at once.
    async fn abandoned(&mut self) {
        let case = "caller gives up after 15 ms";
        for variant in self.variants(case) {
            for _ in 0..self.times(20) {
                let script = answering(Duration::ZERO);
                let set = self.set(variant, &[Some(script)], true).await;
                // Open the connection first, so the abandoned question has been sent.
                lookup(&set.client, "h9.test").await;
                let before = set.questions();
                let early = Duration::from_millis(15);
                let gone = tokio::time::timeout(early, set.client.resolve("h1.test")).await;
                assert!(gone.is_err());
                let (outcome, took) = lookup(&set.client, "h1.test").await;
                assert_eq!(outcome, Outcome::Both);
                let asked = (set.questions() - before) as f64;
                self.log.add(case, variant, "next caller (ms)", ms(took));
                self.log.add(case, variant, "questions", asked);
            }
        }
    }

    /// No scripted delay, so what is left is the clients' and the fixture's own work.
    async fn overhead(&mut self) {
        let script = Script {
            handshake: Duration::ZERO,
            a: Reply::After(Duration::ZERO, Answer::Address),
            aaaa: Reply::After(Duration::ZERO, Answer::Address),
        };
        let case = "no delay";
        for variant in self.variants(case) {
            for _ in 0..self.times(5) {
                let set = self.set(variant, &[Some(script)], true).await;
                lookup(&set.client, "h0.test").await;
                for host in 1..=250 {
                    let (outcome, took) = lookup(&set.client, &format!("h{host}.test")).await;
                    assert_eq!(outcome, Outcome::Both);
                    self.log.add(case, variant, "one lookup (ms)", ms(took));
                }
            }
        }
    }

    /// Heap held after 250 more hosts. The fixture keeps no per-host state.
    async fn memory(&mut self) {
        let script = Script {
            handshake: Duration::ZERO,
            a: Reply::After(Duration::ZERO, Answer::Address),
            aaaa: Reply::After(Duration::ZERO, Answer::Address),
        };
        let case = "memory";
        for variant in self.variants(case) {
            let before = live();
            let set = self.set(variant, &[Some(script)], true).await;
            lookup(&set.client, "h0.test").await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let first = live();
            for host in 1..=250 {
                lookup(&set.client, &format!("h{host}.test")).await;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            if let Client::Current(dns) = &set.client {
                assert_eq!(dns.hosts(), 251);
            }
            let mut add = |metric: &str, value: i64| {
                self.log.add(case, variant, metric, value as f64 / 1024.0);
            };
            add("client and fixture after 1 host (KiB)", first - before);
            add("added by 250 hosts (KiB)", live() - first);
        }
    }
}

/// Both families after one 30 ms round trip.
fn answering(handshake: Duration) -> Script {
    Script {
        handshake,
        a: Reply::After(RTT, Answer::Address),
        aaaa: Reply::After(RTT, Answer::Address),
    }
}

fn both(reply: Reply) -> Option<Script> {
    Some(Script {
        handshake: Duration::ZERO,
        a: reply,
        aaaa: reply,
    })
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let path = arguments
        .next()
        .expect("usage: dns <samples.csv> [quick] [variant=<name>] [case=<text>]");
    let (mut quick, mut variant, mut case) = (false, None, None);
    for argument in arguments {
        match argument.split_once('=') {
            Some(("variant", name)) => variant = Some(name.to_owned()),
            Some(("case", text)) => case = Some(text.to_owned()),
            None if argument == "quick" => quick = true,
            _ => panic!("unknown argument {argument}"),
        }
    }
    let runtime = || {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    };
    let (server, client) = (runtime(), runtime());
    let mut bench = Bench {
        log: Log::create(&path),
        identity: Arc::new(Identity::new()),
        server: server.handle().clone(),
        quick,
        variant,
        case,
    };
    client.block_on(run(&mut bench));
}

async fn run(bench: &mut Bench) {
    let ok = answering(Duration::ZERO);
    bench.memory().await;
    bench.overhead().await;
    bench.healthy("30 ms answers", ok, true).await;
    // TCP and TLS 1.3 take one round trip each before the question.
    let far = answering(RTT * 2);
    bench
        .healthy("30 ms answers + 60 ms connect", far, false)
        .await;
    bench.concurrent("10 callers for 1 host", 10, 1).await;
    bench.concurrent("8 callers for 8 hosts", 8, 8).await;
    bench.concurrent("32 callers for 32 hosts", 32, 32).await;
    bench.abandoned().await;
    if HTTP2 {
        return;
    }

    let with = |a, aaaa| {
        Some(Script {
            handshake: Duration::ZERO,
            a,
            aaaa,
        })
    };
    let address = Reply::After(RTT, Answer::Address);
    let slow = Reply::After(Duration::from_millis(2500), Answer::Address);
    let none = Reply::After(RTT, Answer::NoData);
    let same = |script| [script, script];
    type Case = (&'static str, usize, [Option<Script>; 2], bool, Outcome);
    let cases: Vec<Case> = vec![
        (
            "AAAA has no records",
            10,
            same(with(address, none)),
            true,
            Outcome::V4,
        ),
        (
            "A has no records",
            10,
            same(with(none, address)),
            true,
            Outcome::V6,
        ),
        (
            "AAAA after 2.5 s",
            3,
            same(with(address, slow)),
            true,
            Outcome::V4,
        ),
        (
            "AAAA hangs",
            3,
            same(with(address, Reply::Hang)),
            true,
            Outcome::V4,
        ),
        (
            "A hangs",
            3,
            same(with(Reply::Hang, address)),
            true,
            Outcome::V6,
        ),
        (
            "first resolver hangs",
            3,
            [both(Reply::Hang), Some(ok)],
            true,
            Outcome::Both,
        ),
        (
            "first resolver refuses",
            10,
            [None, Some(ok)],
            true,
            Outcome::Both,
        ),
        (
            "first resolver sends HTTP 500",
            10,
            [both(Reply::Error), Some(ok)],
            true,
            Outcome::Both,
        ),
        (
            "first resolver sends garbage",
            10,
            [both(Reply::Garbage), Some(ok)],
            true,
            Outcome::Both,
        ),
        (
            "both resolvers refuse",
            10,
            [None, None],
            true,
            Outcome::System,
        ),
        (
            "both resolvers hang",
            2,
            same(both(Reply::Hang)),
            true,
            Outcome::System,
        ),
        (
            "untrusted certificate",
            10,
            same(Some(ok)),
            false,
            Outcome::System,
        ),
        (
            "NXDOMAIN",
            10,
            same(both(Reply::After(RTT, Answer::NxDomain))),
            true,
            Outcome::System,
        ),
        (
            "sinkhole answer",
            10,
            same(both(Reply::After(RTT, Answer::Sinkhole))),
            true,
            Outcome::System,
        ),
    ];
    for (case, times, scripts, trusted, contract) in cases {
        bench
            .failure(case, times, &scripts, trusted, contract)
            .await;
    }
}
