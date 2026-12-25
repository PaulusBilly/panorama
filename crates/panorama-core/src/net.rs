//! Decides which of Panorama's own requests may use the network now, across every client.
//!
//! Playback reports how it is doing through [`Network::play`]. While it is healthy, less urgent
//! requests run a few at a time; while it starts, seeks or runs low, they nearly stop. Requests
//! wait here before they are sent, so no request's own deadline is spent waiting, and they hold
//! their [`Permit`] until the body is in.
//!
//! The film's own bytes, its recovery, and party commands never ask: there is nothing to wait
//! for. FFmpeg's own connections, torrents and party traffic are outside these clients and are
//! not slowed here either.

use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

/// Longest a visible request waits before it gets a place of its own.
pub const VISIBLE_WAIT: Duration = Duration::from_secs(2);
/// Longest a speculative request waits before it gets a place of its own.
pub const SPECULATIVE_WAIT: Duration = Duration::from_secs(15);
/// An urgent report nobody repeats stops counting: an external player sends no more of them.
pub const URGENT_FOR: Duration = Duration::from_secs(30);

/// Why a request was made, most important first.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Priority {
    /// Chosen by the user or needed to play: an opened film's sources, subtitles. Never waits.
    Selected,
    /// On screen: film details, catalogs, search, artwork.
    Visible,
    /// A guess: hovered films, neighbouring artwork, trailers.
    Speculative,
}

/// How the film being played is doing.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Need {
    /// Enough is buffered.
    Healthy,
    /// Starting, seeking, waiting for data or running low.
    Urgent,
}

impl Priority {
    /// How many requests of this priority run at once.
    fn limit(self, need: Option<Need>) -> usize {
        match (self, need) {
            (Self::Selected, _) | (Self::Visible, None) => usize::MAX,
            (Self::Visible, Some(Need::Healthy)) => 4,
            (Self::Visible, Some(Need::Urgent)) => 1,
            (Self::Speculative, None) => 8,
            (Self::Speculative, Some(Need::Healthy)) => 1,
            (Self::Speculative, Some(Need::Urgent)) => 0,
        }
    }

    fn patience(self) -> Duration {
        match self {
            Self::Selected => Duration::ZERO,
            Self::Visible => VISIBLE_WAIT,
            Self::Speculative => SPECULATIVE_WAIT,
        }
    }
}

/// The scheduler every client shares. Clones are the same scheduler.
#[derive(Clone, Default)]
pub struct Network(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Woken whenever an answer to "may I go?" could have changed.
    changed: Notify,
}

#[derive(Default)]
struct State {
    next: u64,
    waiting: Vec<(u64, Class)>,
    running: Vec<Running>,
    plays: Vec<(u64, Need, Instant)>,
}

struct Running {
    id: u64,
    class: Class,
    /// Let in for having waited long enough, beside the limit.
    aged: bool,
}

impl State {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// What playback needs, and when that changes by itself.
    fn need(&self, now: Instant) -> (Option<Need>, Option<Instant>) {
        let mut need = None;
        let mut until = None;
        for (_, reported, at) in &self.plays {
            let expires = *at + URGENT_FOR;
            let reported = match reported {
                Need::Urgent if now >= expires => Need::Healthy,
                reported => *reported,
            };
            if reported == Need::Urgent {
                until = Some(until.map_or(expires, |until: Instant| until.max(expires)));
            }
            need = need.max(Some(reported));
        }
        (need, until)
    }

    /// Whether the request `id`, waiting since `since`, may go; whether it goes for its age.
    fn admits(&self, id: u64, class: &Class, since: Instant, now: Instant) -> Option<bool> {
        let priority = class.priority();
        if priority == Priority::Selected {
            return Some(false);
        }
        // Requests go in order, after every more important one.
        if self
            .waiting
            .iter()
            .any(|(other, class)| (class.priority(), *other) < (priority, id))
        {
            // One that has waited long enough may pass the more important ones, but not its
            // own elders.
            let eldest = !self
                .waiting
                .iter()
                .any(|(other, class)| class.priority() == priority && *other < id);
            return (eldest && self.aged(priority, since, now)).then_some(true);
        }
        let running = self
            .running
            .iter()
            .filter(|running| !running.aged && running.class.priority() == priority)
            .count();
        if running < priority.limit(self.need(now).0) {
            return Some(false);
        }
        self.aged(priority, since, now).then_some(true)
    }

    fn aged(&self, priority: Priority, since: Instant, now: Instant) -> bool {
        now.duration_since(since) >= priority.patience()
            && !self
                .running
                .iter()
                .any(|running| running.aged && running.class.priority() == priority)
    }
}

impl Network {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A priority that requests carry. Clones share it, so raising it reaches requests that
    /// are already waiting.
    pub fn class(&self, priority: Priority) -> Class {
        Class {
            network: self.clone(),
            priority: Arc::new(AtomicU8::new(priority as u8)),
        }
    }

    /// Announces a film about to play. It starts urgent, and counts until dropped.
    pub fn play(&self) -> Play {
        let mut state = self.state();
        let id = state.id();
        state.plays.push((id, Need::Urgent, Instant::now()));
        drop(state);
        Play {
            network: self.clone(),
            id,
        }
    }

    /// Requests waiting for their turn, and under way.
    pub fn load(&self) -> (usize, usize) {
        let state = self.state();
        (state.waiting.len(), state.running.len())
    }

    /// What playback needs now, `None` while nothing plays.
    pub fn need(&self) -> Option<Need> {
        self.state().need(Instant::now()).0
    }
}

/// A film being played, see [`Network::play`].
pub struct Play {
    network: Network,
    id: u64,
}

impl Play {
    /// Reports how the film is doing. [`Need::Urgent`] holds for [`URGENT_FOR`] unless repeated.
    pub fn report(&self, need: Need) {
        let now = Instant::now();
        let mut state = self.network.state();
        let before = state.need(now).0;
        if let Some(play) = state.plays.iter_mut().find(|play| play.0 == self.id) {
            (play.1, play.2) = (need, now);
        }
        let changed = state.need(now).0 != before;
        drop(state);
        if changed {
            self.network.0.changed.notify_waiters();
        }
    }
}

impl Drop for Play {
    fn drop(&mut self) {
        self.network.state().plays.retain(|play| play.0 != self.id);
        self.network.0.changed.notify_waiters();
    }
}

/// The priority of a piece of work and all its requests.
#[derive(Clone)]
pub struct Class {
    network: Network,
    priority: Arc<AtomicU8>,
}

impl Default for Class {
    /// Visible, on a scheduler of its own: what a client uses until it joins a shared one.
    fn default() -> Self {
        Network::default().class(Priority::Visible)
    }
}

impl Class {
    pub fn priority(&self) -> Priority {
        match self.priority.load(Ordering::Relaxed) {
            0 => Priority::Selected,
            1 => Priority::Visible,
            _ => Priority::Speculative,
        }
    }

    /// Makes the work at least this important; never less.
    pub fn raise(&self, priority: Priority) {
        if self.priority.fetch_min(priority as u8, Ordering::Relaxed) > priority as u8 {
            self.network.0.changed.notify_waiters();
        }
    }

    /// Waits until the work is something the user chose, which may never happen.
    pub(crate) async fn selected(&self) {
        loop {
            let changed = self.network.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.priority() == Priority::Selected {
                return;
            }
            changed.await;
        }
    }

    /// Waits for this request's turn. Hold the permit until the response has been read; drop
    /// the future to give up the place in line.
    pub async fn admit(&self) -> Permit {
        let now = Instant::now();
        let ticket = {
            let mut state = self.network.state();
            let id = state.id();
            state.waiting.push((id, self.clone()));
            Ticket {
                network: &self.network,
                id,
            }
        };
        loop {
            let changed = self.network.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let wake = {
                let mut state = self.network.state();
                let current = Instant::now();
                if let Some(aged) = state.admits(ticket.id, self, now, current) {
                    state.running.push(Running {
                        id: ticket.id,
                        class: self.clone(),
                        aged,
                    });
                    drop(state);
                    // Dropping the ticket leaves the line and lets the next one look.
                    return Permit {
                        network: self.network.clone(),
                        id: ticket.id,
                    };
                }
                [
                    Some(now + self.priority().patience()),
                    state.need(current).1,
                ]
                .into_iter()
                .flatten()
                .filter(|at| *at > current)
                .min()
            };
            match wake {
                Some(at) => {
                    tokio::select! {
                        () = changed => {}
                        () = tokio::time::sleep_until(at) => {}
                    }
                }
                None => changed.await,
            }
        }
    }
}

/// A place in the line, left on drop.
struct Ticket<'a> {
    network: &'a Network,
    id: u64,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.network
            .state()
            .waiting
            .retain(|(id, _)| *id != self.id);
        self.network.0.changed.notify_waiters();
    }
}

/// A request's place on the network, given back on drop.
pub struct Permit {
    network: Network,
    id: u64,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.network
            .state()
            .running
            .retain(|running| running.id != self.id);
        self.network.0.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use tokio::time::{advance, timeout};

    /// Whether `work` is done without any time passing.
    async fn now<T>(work: impl Future<Output = T>) -> Option<T> {
        timeout(Duration::from_millis(1), work).await.ok()
    }

    async fn hold(network: &Network, priority: Priority, count: usize) -> Vec<Permit> {
        let mut held = Vec::new();
        for _ in 0..count {
            let Some(permit) = now(network.class(priority).admit()).await else {
                break;
            };
            held.push(permit);
        }
        held
    }

    #[tokio::test(start_paused = true)]
    async fn pressure_narrows_lower_priorities_only() {
        let network = Network::default();
        assert_eq!(hold(&network, Priority::Visible, 20).await.len(), 20);
        assert_eq!(hold(&network, Priority::Speculative, 20).await.len(), 8);
        let play = network.play();
        assert_eq!(network.need(), Some(Need::Urgent));
        assert_eq!(hold(&network, Priority::Selected, 20).await.len(), 20);
        assert_eq!(hold(&network, Priority::Visible, 20).await.len(), 1);
        assert_eq!(hold(&network, Priority::Speculative, 20).await.len(), 0);
        play.report(Need::Healthy);
        assert_eq!(hold(&network, Priority::Visible, 20).await.len(), 4);
        assert_eq!(hold(&network, Priority::Speculative, 20).await.len(), 1);
        drop(play);
        assert_eq!(network.need(), None);
        assert_eq!(hold(&network, Priority::Visible, 20).await.len(), 20);
    }

    #[tokio::test(start_paused = true)]
    async fn visible_work_goes_before_older_guesses() {
        let network = Network::default();
        let play = network.play();
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for (name, priority) in [
            ("guess", Priority::Speculative),
            ("first", Priority::Visible),
            ("second", Priority::Visible),
        ] {
            let (class, order) = (network.class(priority), order.clone());
            tasks.push(tokio::spawn(async move {
                let permit = class.admit().await;
                order.lock().unwrap().push(name);
                tokio::time::sleep(Duration::from_millis(100)).await;
                drop(permit);
            }));
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(*order.lock().unwrap(), ["first", "second"]);
        play.report(Need::Healthy);
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), ["first", "second", "guess"]);
    }

    /// Hours of urgency still let old requests through, one at a time.
    #[tokio::test(start_paused = true)]
    async fn nothing_waits_forever() {
        let network = Network::default();
        let play = network.play();
        let _busy = hold(&network, Priority::Visible, 1).await;
        let started = Instant::now();
        let guess = tokio::spawn({
            let class = network.class(Priority::Speculative);
            async move {
                let _permit = class.admit().await;
                started.elapsed()
            }
        });
        let visible: Vec<_> = (0..3)
            .map(|_| {
                let class = network.class(Priority::Visible);
                tokio::spawn(async move {
                    let _permit = class.admit().await;
                    let waited = started.elapsed();
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    waited
                })
            })
            .collect();
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            play.report(Need::Urgent);
        }
        let mut waits = Vec::new();
        for task in visible {
            waits.push(task.await.unwrap().as_secs());
        }
        assert_eq!(waits, [2, 3, 4]);
        assert_eq!(guess.await.unwrap().as_secs(), 15);
    }

    /// A stream of visible requests cannot hold a guess back past its patience.
    #[tokio::test(start_paused = true)]
    async fn guesses_pass_a_busy_screen_once_old_enough() {
        let network = Network::default();
        let play = network.play();
        play.report(Need::Healthy);
        for _ in 0..8 {
            let class = network.class(Priority::Visible);
            tokio::spawn(async move {
                loop {
                    let _permit = class.admit().await;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            });
        }
        tokio::task::yield_now().await;
        let class = network.class(Priority::Speculative);
        let started = Instant::now();
        let _permit = timeout(Duration::from_secs(20), class.admit())
            .await
            .unwrap();
        assert!(started.elapsed() <= SPECULATIVE_WAIT + Duration::from_millis(10));
    }

    #[tokio::test(start_paused = true)]
    async fn raising_reaches_waiting_requests_and_never_lowers() {
        let network = Network::default();
        let _play = network.play();
        let class = network.class(Priority::Speculative);
        let waiting = tokio::spawn({
            let class = class.clone();
            async move { class.admit().await }
        });
        assert!(now(std::future::pending::<()>()).await.is_none());
        assert!(!waiting.is_finished());
        class.raise(Priority::Selected);
        assert!(now(waiting).await.is_some());
        class.raise(Priority::Speculative);
        assert_eq!(class.priority(), Priority::Selected);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_requests_leave_no_trace() {
        let network = Network::default();
        let _play = network.play();
        let held = hold(&network, Priority::Visible, 1).await;
        {
            let class = network.class(Priority::Visible);
            assert!(now(class.admit()).await.is_none());
        }
        assert!(network.state().waiting.is_empty());
        drop(held);
        assert!(network.state().running.is_empty());
        assert_eq!(hold(&network, Priority::Visible, 1).await.len(), 1);
    }

    /// An external player stops reporting; its start must not hold everything back for good.
    #[tokio::test(start_paused = true)]
    async fn an_unrepeated_urgent_report_expires() {
        let network = Network::default();
        let _play = network.play();
        let _first = hold(&network, Priority::Visible, 1).await;
        let class = network.class(Priority::Speculative);
        advance(URGENT_FOR).await;
        assert_eq!(network.need(), Some(Need::Healthy));
        assert!(now(class.admit()).await.is_some());
    }
}
