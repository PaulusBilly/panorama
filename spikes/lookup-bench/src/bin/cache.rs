//! Times the current source lookup cache, Moka's `get_with` and the hybrids.
//! Usage: `cache <samples.csv> [quick] [variant=<name>]`. Panics if the current cache or a hybrid misses a
//! result; prints what Moka alone does where it can't meet the contract.
use std::{
    cell::{Cell, RefCell},
    hint::black_box,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use futures::{
    StreamExt,
    channel::mpsc::{self, UnboundedSender},
    future::join_all,
};
use lookup_bench::{
    Task,
    addons::{FailureKind, Kind, StreamGroup, StreamsEvent},
    cache::{Hybrid, Lookups, MapStore, MokaStore, Shared},
    payload::{ROWS, groups, rows},
    source_lookup::{
        LookupKey,
        access::{CAPACITY, Current, PAGE_TTL, PLAY_TTL},
    },
    stats::{Counting, Log, allocations, live, ms},
};
use tokio::{task::spawn_local, time::sleep};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// When each of the three addons answers.
const ANSWERS: [u64; 3] = [20, 60, 200];
const BARE: &str = "moka get_with";

type Groups = Arc<Vec<StreamGroup>>;
type Tiny = Hybrid<MokaStore<false>>;
type Lru = Hybrid<MokaStore<true>>;
type Map = Hybrid<MapStore>;

fn key(id: &str) -> LookupKey {
    (Kind::Movie, id.to_owned())
}

/// The addon client: cumulative groups as each addon answers, or one failure.
#[derive(Clone)]
struct Addons {
    runtime: tokio::runtime::Handle,
    answer: Option<Groups>,
    starts: Arc<AtomicUsize>,
}

impl Addons {
    fn new(runtime: &tokio::runtime::Handle, answer: Option<Groups>) -> Self {
        Self {
            runtime: runtime.clone(),
            answer,
            starts: Arc::default(),
        }
    }

    async fn ask(self, sender: UnboundedSender<StreamsEvent>) {
        self.starts.fetch_add(1, SeqCst);
        let started = tokio::time::Instant::now();
        for (index, at) in ANSWERS.iter().enumerate() {
            tokio::time::sleep_until(started + Duration::from_millis(*at)).await;
            let Some(answer) = &self.answer else {
                let _ = sender.unbounded_send(StreamsEvent::Failed(FailureKind::Offline));
                return;
            };
            let event = StreamsEvent::Groups(answer[..=index].to_vec().into());
            if sender.unbounded_send(event).is_err() {
                return;
            }
        }
    }
}

struct Job(tokio::task::JoinHandle<()>);

impl Drop for Job {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// `lookup_task` without GPUI: addons answer on the runtime, the owner's thread applies.
fn task<L: Lookups>(
    state: &Rc<RefCell<L>>,
    addons: &Addons,
    key: &LookupKey,
    token: u64,
) -> Task<()> {
    let (sender, mut receiver) = mpsc::unbounded();
    let job = Job(addons.runtime.spawn(addons.clone().ask(sender)));
    let (state, key) = (Rc::downgrade(state), key.clone());
    Task::Running(spawn_local(async move {
        let _job = job;
        while let Some(event) = receiver.next().await {
            let Some(state) = state.upgrade() else { return };
            if !state.borrow_mut().apply(&key, token, event) {
                return;
            }
        }
        if let Some(state) = state.upgrade() {
            state.borrow_mut().finish(&key, token);
        }
    }))
}

#[derive(Clone, Copy, Default)]
struct Seen {
    first: f64,
    last: f64,
    rows: usize,
}

/// A play: joins or starts the lookup and reads it to the end.
async fn play<L: Lookups>(state: Rc<RefCell<L>>, addons: Addons, key: LookupKey) -> Seen {
    let started = Instant::now();
    let mut follow = {
        let mut lookups = state.borrow_mut();
        lookups.ensure(&key, false, PLAY_TTL, false, |token| {
            task(&state, &addons, &key, token)
        });
        lookups.follow(&key).unwrap()
    };
    let mut seen = Seen::default();
    while let Some(event) = follow.next().await {
        if let Shared::Groups(groups) = event
            && !groups.is_empty()
        {
            seen.rows = rows(&groups);
            if seen.first == 0.0 {
                seen.first = ms(started.elapsed());
            }
        }
    }
    seen.last = ms(started.elapsed());
    seen
}

/// Moka on its own. `account` is part of the key only when `keyed`.
#[derive(Clone)]
struct Bare {
    cache: moka::future::Cache<(u64, LookupKey), Groups>,
    account: Rc<Cell<u64>>,
    keyed: bool,
}

impl Bare {
    fn new(keyed: bool) -> Self {
        Self {
            cache: moka::future::Cache::builder()
                .max_capacity(CAPACITY as u64)
                .time_to_live(PAGE_TTL)
                .build(),
            account: Rc::default(),
            keyed,
        }
    }

    fn key(&self, key: &LookupKey) -> (u64, LookupKey) {
        let account = if self.keyed { self.account.get() } else { 0 };
        (account, key.clone())
    }

    async fn ask(addons: Addons) -> Result<Groups, FailureKind> {
        let (sender, mut receiver) = mpsc::unbounded();
        let _job = Job(addons.runtime.spawn(addons.clone().ask(sender)));
        let mut last = Arc::default();
        while let Some(event) = receiver.next().await {
            match event {
                StreamsEvent::Groups(groups) => last = groups,
                StreamsEvent::Failed(kind) => return Err(kind),
                StreamsEvent::NoSources => {}
            }
        }
        Ok(last)
    }

    async fn play(self, addons: Addons, key: LookupKey) -> Seen {
        let started = Instant::now();
        let found = self
            .cache
            .try_get_with(self.key(&key), Self::ask(addons))
            .await;
        let took = ms(started.elapsed());
        Seen {
            first: took,
            last: took,
            rows: found.map(|groups| rows(&groups)).unwrap_or_default(),
        }
    }
}

struct Bench {
    log: Log,
    addons: tokio::runtime::Handle,
    quick: bool,
    /// Only this variant.
    variant: Option<String>,
}

/// Runs `plays` after their delays, and returns what each saw.
async fn joined<F: Future<Output = Seen> + 'static>(
    delays: impl Iterator<Item = u64>,
    play: impl Fn() -> F,
) -> Vec<Seen> {
    let plays = delays.map(|delay| {
        let play = play();
        spawn_local(async move {
            sleep(Duration::from_millis(delay)).await;
            play.await
        })
    });
    let plays: Vec<_> = plays.collect();
    join_all(plays)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect()
}

/// Five plays at once and five 100 ms in, between the second and third addon.
fn arrivals() -> impl Iterator<Item = u64> {
    [0, 100].into_iter().flat_map(|at| [at; 5])
}

impl Bench {
    fn wants(&self, name: &str) -> bool {
        self.variant.as_deref().is_none_or(|only| only == name)
    }

    fn times(&self, full: usize) -> usize {
        if self.quick { 1 } else { full }
    }

    fn progressive(&mut self, variant: &str, seen: &[Seen], starts: usize, bytes: u64) {
        let case = "10 plays for 1 film";
        assert_eq!(starts, 1);
        for (index, seen) in seen.iter().enumerate() {
            assert_eq!(seen.rows, ROWS.iter().sum::<usize>());
            let joined = if index < 5 { "at start" } else { "at 100 ms" };
            self.log.add(
                case,
                variant,
                &format!("first rows; joined {joined} (ms)"),
                seen.first,
            );
            self.log.add(
                case,
                variant,
                &format!("all rows; joined {joined} (ms)"),
                seen.last,
            );
        }
        self.log
            .add(case, variant, "lookups started", starts as f64);
        self.log
            .add(case, variant, "allocated (MiB)", bytes as f64 / 1048576.0);
    }

    async fn delivery<L: Lookups>(&mut self, answer: &Groups) {
        for _ in 0..self.times(20) {
            let state = Rc::new(RefCell::new(L::default()));
            let addons = Addons::new(&self.addons, Some(answer.clone()));
            let before = allocations().1;
            let seen = joined(arrivals(), || {
                play(state.clone(), addons.clone(), key("tt1"))
            })
            .await;
            let bytes = allocations().1 - before;
            self.progressive(L::NAME, &seen, addons.starts.load(SeqCst), bytes);
        }

        // The play that started the lookup leaves at 30 ms; two others stay.
        let state = Rc::new(RefCell::new(L::default()));
        let addons = Addons::new(&self.addons, Some(answer.clone()));
        let first = spawn_local(play(state.clone(), addons.clone(), key("tt1")));
        sleep(Duration::from_millis(10)).await;
        let rest = spawn_local({
            let (state, addons) = (state.clone(), addons.clone());
            async move {
                joined([0, 0].into_iter(), || {
                    play(state.clone(), addons.clone(), key("tt1"))
                })
                .await
            }
        });
        sleep(Duration::from_millis(20)).await;
        first.abort();
        let _ = first.await;
        state.borrow_mut().release();
        let seen = rest.await.unwrap();
        assert_eq!(addons.starts.load(SeqCst), 1);
        self.left(L::NAME, &seen, 1);

        // The account changes at 30 ms while a play waits.
        let state = Rc::new(RefCell::new(L::default()));
        let old = Addons::new(&self.addons, Some(Arc::new(groups("old", &[1, 1, 1]))));
        let new = Addons::new(&self.addons, Some(answer.clone()));
        let waiting = spawn_local(play(state.clone(), old.clone(), key("tt1")));
        sleep(Duration::from_millis(30)).await;
        state
            .borrow_mut()
            .invalidate(|key, token| task(&state, &new, key, token));
        let seen = waiting.await.unwrap();
        let later = play(state.clone(), new.clone(), key("tt1")).await;
        assert_eq!(new.starts.load(SeqCst), 1);
        self.account(L::NAME, seen, later);

        // Ten plays of a failing lookup, then ten more straight after.
        let state = Rc::new(RefCell::new(L::default()));
        let addons = Addons::new(&self.addons, None);
        for _ in 0..2 {
            joined([0; 10].into_iter(), || {
                play(state.clone(), addons.clone(), key("tt1"))
            })
            .await;
        }
        assert_eq!(addons.starts.load(SeqCst), 1);
        self.log.add(
            "failing lookup; 2 x 10 plays",
            L::NAME,
            "lookups started",
            1.0,
        );
    }

    async fn bare(&mut self, answer: &Groups) {
        for _ in 0..self.times(20) {
            let bare = Bare::new(false);
            let addons = Addons::new(&self.addons, Some(answer.clone()));
            let before = allocations().1;
            let seen = joined(arrivals(), || bare.clone().play(addons.clone(), key("tt1"))).await;
            let bytes = allocations().1 - before;
            self.progressive(BARE, &seen, addons.starts.load(SeqCst), bytes);
        }

        let bare = Bare::new(false);
        let addons = Addons::new(&self.addons, Some(answer.clone()));
        let first = spawn_local(bare.clone().play(addons.clone(), key("tt1")));
        sleep(Duration::from_millis(10)).await;
        let rest = spawn_local({
            let (bare, addons) = (bare.clone(), addons.clone());
            async move {
                joined([0, 0].into_iter(), || {
                    bare.clone().play(addons.clone(), key("tt1"))
                })
                .await
            }
        });
        sleep(Duration::from_millis(20)).await;
        first.abort();
        let seen = rest.await.unwrap();
        self.left(BARE, &seen, addons.starts.load(SeqCst));

        for keyed in [false, true] {
            let bare = Bare::new(keyed);
            let old = Addons::new(&self.addons, Some(Arc::new(groups("old", &[1, 1, 1]))));
            let new = Addons::new(&self.addons, Some(answer.clone()));
            let waiting = spawn_local(bare.clone().play(old, key("tt1")));
            sleep(Duration::from_millis(30)).await;
            bare.cache.invalidate_all();
            bare.account.set(1);
            let seen = waiting.await.unwrap();
            let later = bare.clone().play(new, key("tt1")).await;
            let name = if keyed {
                "moka get_with; account in key"
            } else {
                BARE
            };
            self.account(name, seen, later);
        }

        let bare = Bare::new(false);
        let addons = Addons::new(&self.addons, None);
        for _ in 0..2 {
            joined([0; 10].into_iter(), || {
                bare.clone().play(addons.clone(), key("tt1"))
            })
            .await;
        }
        let starts = addons.starts.load(SeqCst) as f64;
        self.log.add(
            "failing lookup; 2 x 10 plays",
            BARE,
            "lookups started",
            starts,
        );
    }

    fn left(&mut self, variant: &str, seen: &[Seen], starts: usize) {
        let case = "first play leaves at 30 ms; 2 stay";
        assert!(
            seen.iter()
                .all(|seen| seen.rows == ROWS.iter().sum::<usize>())
        );
        self.log
            .add(case, variant, "lookups started", starts as f64);
        self.log
            .add(case, variant, "all rows for the rest (ms)", seen[0].last);
    }

    fn account(&mut self, variant: &str, waiting: Seen, later: Seen) {
        let case = "account changes at 30 ms";
        let fresh = ROWS.iter().sum::<usize>();
        for (who, seen) in [("waiting play", waiting), ("next play", later)] {
            let old = seen.rows != fresh;
            let metric = format!("{who} ends with the old account's rows");
            self.log.add(case, variant, &metric, f64::from(old));
            assert!(!old || variant.starts_with(BARE));
        }
    }

    /// Nanoseconds and allocated bytes per operation, in batches. `prepare` isn't timed.
    fn time<T>(
        &mut self,
        (case, variant): (&str, &str),
        (batches, size): (usize, usize),
        mut prepare: impl FnMut(usize) -> T,
        mut run: impl FnMut(T),
    ) {
        for batch in 0..self.times(batches) {
            let inputs: Vec<T> = (0..size)
                .map(|index| prepare(batch * size + index))
                .collect();
            let before = allocations().1;
            let started = Instant::now();
            for input in inputs {
                run(input);
            }
            let took = started.elapsed();
            let bytes = allocations().1 - before;
            let each = |value: f64| value / size as f64;
            self.log
                .add(case, variant, "time (us)", each(took.as_secs_f64() * 1e6));
            self.log.add(
                case,
                variant,
                "allocated (KiB)",
                each(bytes as f64 / 1024.0),
            );
        }
    }

    fn operations<L: Lookups>(&mut self, answer: &Groups) {
        let event = || StreamsEvent::Groups(answer.to_vec().into());
        let store = |lookups: &mut L, key: &LookupKey, event: StreamsEvent| {
            let mut started = 0;
            assert!(lookups.ensure(key, false, PAGE_TTL, true, |token| {
                started = token;
                Task::ready(())
            }));
            assert!(lookups.apply(key, started, event));
            lookups.finish(key, started);
        };
        let empty = live();
        let mut lookups = L::default();
        let made = live();
        for index in 0..CAPACITY {
            store(&mut lookups, &key(&format!("warm{index}")), event());
        }
        let full = live();
        let mut add = |metric: &str, bytes: i64| {
            self.log
                .add("memory", L::NAME, metric, bytes as f64 / 1024.0);
        };
        add("empty (KiB)", made - empty);
        add("24 full lookups (KiB)", full - made);

        // TinyLFU may have turned the last ones away, so use one that is there.
        let held = (0..CAPACITY).map(|i| key(&format!("warm{i}")));
        let film = held
            .clone()
            .find(|key| lookups.groups(key).is_some())
            .unwrap();
        let never = |_| -> Task<()> { unreachable!("reused") };
        self.time(
            ("page opens a kept film", L::NAME),
            (200, 1000),
            |_| (),
            |()| {
                assert!(!lookups.ensure(&film, false, PAGE_TTL, true, never));
                black_box(lookups.groups(&film).unwrap());
            },
        );
        self.time(
            ("play opens a kept film", L::NAME),
            (200, 20),
            |_| (),
            |()| {
                assert!(!lookups.ensure(&film, false, PLAY_TTL, false, never));
                let follow = lookups.follow(&film).unwrap();
                let events = futures::executor::block_on(follow.collect::<Vec<_>>());
                assert_eq!(black_box(events).len(), 1);
            },
        );
        let absent = key("absent");
        self.time(
            ("film not kept", L::NAME),
            (200, 1000),
            |_| (),
            |()| {
                assert!(black_box(lookups.groups(&absent)).is_none());
            },
        );
        self.time(
            ("store one; evict one", L::NAME),
            (100, 5),
            |index| (key(&format!("new{index}")), event()),
            |(key, event)| store(&mut lookups, &key, event),
        );

        let shared = key("followed");
        let mut token = 0;
        lookups.ensure(&shared, false, PAGE_TTL, true, |started| {
            token = started;
            Task::ready(())
        });
        let mut follows: Vec<_> = (0..10).map(|_| lookups.follow(&shared).unwrap()).collect();
        self.time(
            ("one answer to 10 plays", L::NAME),
            (100, 1),
            |_| event(),
            |event| {
                assert!(lookups.apply(&shared, token, event));
                for follow in &mut follows {
                    black_box(futures::executor::block_on(follow.next()).unwrap());
                }
            },
        );
        drop((follows, lookups));

        for _ in 0..self.times(20) {
            let mut lookups = L::default();
            for index in 0..CAPACITY {
                store(&mut lookups, &key(&format!("warm{index}")), event());
            }
            let before = live();
            let started = Instant::now();
            lookups.invalidate(|_, _| unreachable!("nothing runs"));
            let took = started.elapsed();
            self.log.add(
                "account change; 24 kept",
                L::NAME,
                "time (us)",
                took.as_secs_f64() * 1e6,
            );
            let freed = (before - live()) as f64 / 1024.0;
            self.log.add(
                "account change; 24 kept",
                L::NAME,
                "freed at once (KiB)",
                freed,
            );
        }
    }

    async fn bare_operations(&mut self, answer: &Groups) {
        let full = || Arc::new(answer.to_vec());
        let empty = live();
        let bare = Bare::new(false);
        let made = live();
        for index in 0..CAPACITY {
            let key = bare.key(&key(&format!("warm{index}")));
            bare.cache.insert(key, full()).await;
        }
        bare.cache.run_pending_tasks().await;
        self.log.add(
            "memory",
            BARE,
            "empty (KiB)",
            (made - empty) as f64 / 1024.0,
        );
        self.log.add(
            "memory",
            BARE,
            "24 full lookups (KiB)",
            (live() - made) as f64 / 1024.0,
        );
        let film = bare.key(&key("warm0"));
        for case in ["page opens a kept film", "play opens a kept film"] {
            self.time(
                (case, BARE),
                (200, 1000),
                |_| (),
                |()| {
                    let unused = async { unreachable!("kept") };
                    let found = bare.cache.get_with_by_ref(&film, unused);
                    black_box(futures::executor::block_on(found));
                },
            );
        }
        let absent = bare.key(&key("absent"));
        self.time(
            ("film not kept", BARE),
            (200, 1000),
            |_| (),
            |()| {
                assert!(futures::executor::block_on(bare.cache.get(&absent)).is_none());
            },
        );
        self.time(
            ("store one; evict one", BARE),
            (100, 5),
            |index| (bare.key(&key(&format!("new{index}"))), answer.to_vec()),
            |(key, groups)| {
                futures::executor::block_on(async {
                    bare.cache.insert(key, Arc::new(groups)).await;
                    bare.cache.run_pending_tasks().await;
                });
            },
        );
    }

    /// Share of film visits answered from the cache over synthetic browsing.
    fn browsing<L: Lookups>(&mut self) {
        for returns in [20, 50, 80] {
            self.trace::<L>(
                &format!("browsing; {returns}% go back"),
                |random, step, seen| {
                    // Going back picks one of the last 40 distinct films, recent ones more often.
                    if seen.len() > 1 && random(100) < returns {
                        let reach = seen.len().min(40);
                        seen[seen.len() - 1 - random(reach).min(random(reach))]
                    } else {
                        step + 10_000
                    }
                },
            );
        }
        // Popularity: film n is visited in proportion to 1/n.
        let weights: Vec<f64> = (1..=400).map(|rank| 1.0 / f64::from(rank)).collect();
        let total: f64 = weights.iter().sum();
        self.trace::<L>("400 films by popularity", |random, _, _| {
            let mut left = random(1_000_000) as f64 / 1e6 * total;
            weights
                .iter()
                .position(|weight| {
                    left -= weight;
                    left < 0.0
                })
                .unwrap_or(0)
        });
    }

    fn trace<L: Lookups>(
        &mut self,
        case: &str,
        mut pick: impl FnMut(&mut dyn FnMut(usize) -> usize, usize, &[usize]) -> usize,
    ) {
        // Seeded per case, so every variant sees the same visits.
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = move |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as usize % below
        };
        let mut lookups = L::default();
        let mut seen: Vec<usize> = vec![];
        let (mut hits, mut refused) = (0, 0);
        let visits = 5000;
        for step in 0..visits {
            let film = pick(&mut random, step, &seen);
            seen.retain(|other| *other != film);
            seen.push(film);
            let key = key(&film.to_string());
            let mut started = None;
            lookups.ensure(&key, false, PAGE_TTL, true, |token| {
                started = Some(token);
                Task::ready(())
            });
            let Some(token) = started else {
                hits += 1;
                continue;
            };
            lookups.apply(&key, token, StreamsEvent::Groups(groups("t", &[1]).into()));
            lookups.finish(&key, token);
            refused += usize::from(lookups.groups(&key).is_none());
        }
        let percent = |count: usize| count as f64 * 100.0 / visits as f64;
        self.log.add(case, L::NAME, "reused (%)", percent(hits));
        self.log.add(
            case,
            L::NAME,
            "gone as soon as it finished (%)",
            percent(refused),
        );
    }

    async fn all<L: Lookups>(&mut self, answer: &Groups) {
        if !self.wants(L::NAME) {
            return;
        }
        println!("{}", L::NAME);
        self.delivery::<L>(answer).await;
        self.operations::<L>(answer);
        self.browsing::<L>();
    }
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let path = arguments
        .next()
        .expect("usage: cache <samples.csv> [quick] [variant=<name>]");
    let (mut quick, mut variant) = (false, None);
    for argument in arguments {
        match argument.split_once('=') {
            Some(("variant", name)) => variant = Some(name.to_owned()),
            None if argument == "quick" => quick = true,
            _ => panic!("unknown argument {argument}"),
        }
    }
    // Addons answer on worker threads; the cache has one owner, as on GPUI's main thread.
    let addons = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_time()
        .build()
        .unwrap();
    let main = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let mut bench = Bench {
        log: Log::create(&path),
        addons: addons.handle().clone(),
        quick,
        variant,
    };
    let answer = Arc::new(groups("tt1", &ROWS));
    tokio::task::LocalSet::new().block_on(&main, async {
        bench.all::<Current>(&answer).await;
        if bench.wants(BARE) {
            println!("{BARE}");
            bench.bare(&answer).await;
            bench.bare_operations(&answer).await;
        }
        bench.all::<Tiny>(&answer).await;
        bench.all::<Lru>(&answer).await;
        bench.all::<Map>(&answer).await;
    });
}
