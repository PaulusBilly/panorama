//! Which title an IMDb id is on TMDB, remembered: a title's artwork, names and episodes each
//! need it, and asking once serves all three.

use super::{Artwork, TmdbAccess, TmdbError, artwork_from};
use crate::net::Class;
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{sync::OnceCell, time::Instant};

/// Titles remembered at once. Past it the longest asked is forgotten.
const REMEMBERED: usize = 500;
/// How long an answer is reused, so a title TMDB adds or changes shows in a long session.
const FRESH: Duration = Duration::from_secs(60 * 60);
/// The same for a title without artwork: long enough for one page's lookups. The app saves that
/// there was none for weeks, so it must not be told so by an old answer.
const FRESH_BARE: Duration = Duration::from_secs(60);

/// The film and the show TMDB lists under one IMDb id; usually only one of them is there.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Found {
    pub movie: Listed,
    pub show: Listed,
}

/// What a lookup says of one title; empty when TMDB lists none of that kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Listed {
    pub id: Option<u64>,
    pub artwork: Option<Artwork>,
}

impl Found {
    pub fn from(answer: &Value) -> Self {
        let first = |results: &str| {
            let listed = &answer[results][0];
            Listed {
                id: listed["id"].as_u64(),
                artwork: artwork_from(listed),
            }
        };
        Self {
            movie: first("movie_results"),
            show: first("tv_results"),
        }
    }

    fn fresh_for(&self) -> Duration {
        if self.movie.artwork.is_some() || self.show.artwork.is_some() {
            FRESH
        } else {
            FRESH_BARE
        }
    }
}

/// Oldest first.
#[derive(Default)]
pub(super) struct Finds(Mutex<VecDeque<Entry>>);

struct Entry {
    access: TmdbAccess,
    imdb: String,
    asked: Instant,
    /// Empty until TMDB answers; whoever asks meanwhile waits here for the request under way. A
    /// failure is for those already waiting: the next to look the title up drops the entry.
    answer: Arc<OnceCell<Answer>>,
}

type Answer = Result<Found, TmdbError>;

impl Finds {
    /// The remembered answer for `imdb`, else what `fetch` brings. One request runs at a time,
    /// and everyone waiting shares how it ends, even a failure, so nobody sits through one
    /// timeout after another. Only if its caller goes away does the next one send its own.
    ///
    /// Each caller waits its own turn on the network before it joins, so an urgent one is never
    /// held up by a guess still in line: it goes first, and the guess finds the answer here.
    pub async fn find(
        &self,
        class: &Class,
        access: &TmdbAccess,
        imdb: &str,
        fetch: impl Future<Output = Answer>,
    ) -> Answer {
        if let Some(answer) = self.entry(access, imdb).get() {
            return answer.clone();
        }
        let _permit = class.admit().await;
        // Looked up again: a request that failed while this one was in line is not its own.
        let entry = self.entry(access, imdb);
        entry.get_or_init(|| fetch).await.clone()
    }

    /// Where the answer for `imdb` is or will be. An earlier failure is dropped first.
    fn entry(&self, access: &TmdbAccess, imdb: &str) -> Arc<OnceCell<Answer>> {
        let now = Instant::now();
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|entry| {
            let fresh = match entry.answer.get() {
                Some(Ok(found)) => found.fresh_for(),
                Some(Err(_)) => return false,
                None => FRESH,
            };
            now.duration_since(entry.asked) < fresh
        });
        if let Some(entry) = entries
            .iter()
            .find(|entry| entry.imdb == imdb && entry.access == *access)
        {
            return entry.answer.clone();
        }
        if entries.len() >= REMEMBERED {
            entries.pop_front();
        }
        let answer = Arc::<OnceCell<Answer>>::default();
        entries.push_back(Entry {
            access: access.clone(),
            imdb: imdb.to_owned(),
            asked: now,
            answer: answer.clone(),
        });
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::{super::TIMEOUT, *};
    use crate::net::{Network, Priority};
    use std::{
        future::{pending, ready},
        sync::atomic::{AtomicUsize, Ordering},
    };
    use tokio::{sync::Notify, task::JoinHandle, time::timeout};

    fn film(id: u64) -> Found {
        Found {
            movie: Listed {
                id: Some(id),
                artwork: Some(Artwork::default()),
            },
            ..Found::default()
        }
    }

    /// Whether `work` is done without any time passing.
    async fn now<T>(work: impl Future<Output = T>) -> Option<T> {
        timeout(Duration::from_millis(1), work).await.ok()
    }

    /// Lets every spawned caller get as far as it can.
    async fn settle() {
        assert!(now(pending::<()>()).await.is_none());
    }

    /// A lookup service that counts the requests it is sent.
    #[derive(Clone, Default)]
    struct Asking {
        finds: Arc<Finds>,
        network: Network,
        sent: Arc<AtomicUsize>,
    }

    impl Asking {
        async fn ask(
            &self,
            priority: Priority,
            access: &TmdbAccess,
            imdb: &str,
            answer: impl Future<Output = Answer>,
        ) -> Answer {
            let fetch = async {
                self.sent.fetch_add(1, Ordering::SeqCst);
                answer.await
            };
            let class = self.network.class(priority);
            self.finds.find(&class, access, imdb, fetch).await
        }

        fn spawn(
            &self,
            priority: Priority,
            answer: impl Future<Output = Answer> + Send + 'static,
        ) -> JoinHandle<Answer> {
            let asking = self.clone();
            tokio::spawn(async move {
                asking
                    .ask(priority, &TmdbAccess::Shared, "tt1", answer)
                    .await
            })
        }

        fn sent(&self) -> usize {
            self.sent.load(Ordering::SeqCst)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn callers_at_the_same_time_share_one_request() {
        let asking = Asking::default();
        let gate = Arc::new(Notify::new());
        let callers: Vec<_> = (0..5)
            .map(|_| {
                let gate = gate.clone();
                asking.spawn(Priority::Visible, async move {
                    gate.notified().await;
                    Ok(film(1))
                })
            })
            .collect();
        settle().await;
        assert_eq!(asking.sent(), 1);
        gate.notify_one();
        for caller in callers {
            assert_eq!(caller.await.unwrap(), Ok(film(1)));
        }
        assert_eq!(asking.sent(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_goes_away_leaves_the_others_answered() {
        let asking = Asking::default();
        let leader = asking.spawn(Priority::Visible, pending());
        settle().await;
        let gate = Arc::new(Notify::new());
        let next = asking.spawn(Priority::Visible, {
            let gate = gate.clone();
            async move {
                gate.notified().await;
                Ok(film(1))
            }
        });
        settle().await;
        let joined = asking.spawn(Priority::Visible, pending());
        settle().await;
        assert_eq!(asking.sent(), 1);

        leader.abort();
        settle().await;
        assert_eq!(asking.sent(), 2, "the next caller sends its own");
        joined.abort();
        settle().await;
        gate.notify_one();
        assert_eq!(next.await.unwrap(), Ok(film(1)));
        assert_eq!(asking.sent(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn callers_waiting_on_a_hung_request_fail_together() {
        let asking = Asking::default();
        let hung = async || {
            let answer = timeout(TIMEOUT, pending::<Answer>()).await;
            answer.unwrap_or(Err(TmdbError::Network))
        };
        let started = Instant::now();
        let callers = [(); 3].map(|()| asking.spawn(Priority::Visible, hung()));
        for caller in callers {
            assert_eq!(caller.await.unwrap(), Err(TmdbError::Network));
        }
        assert_eq!((started.elapsed(), asking.sent()), (TIMEOUT, 1));

        let later = asking.spawn(Priority::Visible, ready(Ok(film(1))));
        assert_eq!(later.await.unwrap(), Ok(film(1)));
        assert_eq!(asking.sent(), 2, "the failure was not kept");
    }

    #[tokio::test(start_paused = true)]
    async fn a_guess_in_line_does_not_take_an_earlier_failure() {
        let asking = Asking::default();
        let play = asking.network.play();
        let guess = asking.spawn(Priority::Speculative, ready(Ok(film(1))));
        settle().await;
        let visible = asking.spawn(Priority::Visible, ready(Err(TmdbError::Network)));
        assert_eq!(visible.await.unwrap(), Err(TmdbError::Network));
        drop(play);
        assert_eq!(guess.await.unwrap(), Ok(film(1)));
        assert_eq!(asking.sent(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn another_key_or_id_is_another_request() {
        let asking = Asking::default();
        let own = |key: &str| TmdbAccess::Own(key.into());
        for (id, (access, imdb)) in [
            (TmdbAccess::Shared, "tt1"),
            (TmdbAccess::Shared, "tt2"),
            (own("a"), "tt1"),
            (own("b"), "tt1"),
        ]
        .into_iter()
        .enumerate()
        {
            let found = film(id as u64);
            // The second time is answered from the first.
            for answer in [Ok(found.clone()), Err(TmdbError::Network)] {
                let got = asking.ask(Priority::Visible, &access, imdb, ready(answer));
                assert_eq!(got.await, Ok(found.clone()));
            }
        }
        assert_eq!(asking.sent(), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn a_guess_still_in_line_holds_nobody_up() {
        let asking = Asking::default();
        let play = asking.network.play();
        let guess = asking.spawn(Priority::Speculative, ready(Err(TmdbError::Network)));
        settle().await;
        assert_eq!((asking.network.load(), asking.sent()), ((1, 0), 0));

        let visible = asking.spawn(Priority::Visible, ready(Ok(film(1))));
        assert_eq!(now(visible).await.unwrap().unwrap(), Ok(film(1)));
        assert!(!guess.is_finished());

        drop(play);
        assert_eq!(guess.await.unwrap(), Ok(film(1)));
        assert_eq!(asking.sent(), 1, "the guess found the answer waiting");
    }

    #[tokio::test(start_paused = true)]
    async fn a_title_without_artwork_is_soon_asked_again() {
        let asking = Asking::default();
        let ask = async |answer: Found| {
            let answer = ready(Ok(answer));
            let found = asking.ask(Priority::Visible, &TmdbAccess::Shared, "tt1", answer);
            found.await.unwrap()
        };
        assert_eq!(ask(Found::default()).await, Found::default());
        tokio::time::advance(FRESH_BARE - Duration::from_secs(1)).await;
        assert_eq!(ask(film(1)).await, Found::default(), "shared by one page");
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(ask(film(1)).await, film(1), "added since");
        assert_eq!(asking.sent(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn answers_are_forgotten_with_age_and_past_the_limit() {
        let asking = Asking::default();
        let ask = async |imdb: &str| {
            let answer = ready(Ok(film(1)));
            let found = asking.ask(Priority::Visible, &TmdbAccess::Shared, imdb, answer);
            found.await.unwrap();
            asking.sent()
        };
        assert_eq!(ask("tt0").await, 1);
        tokio::time::advance(FRESH - Duration::from_secs(1)).await;
        assert_eq!(ask("tt0").await, 1);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(ask("tt0").await, 2);

        for title in 1..=REMEMBERED {
            ask(&format!("tt{title}")).await;
        }
        assert_eq!(asking.finds.0.lock().unwrap().len(), REMEMBERED);
        let sent = asking.sent();
        assert_eq!(ask("tt1").await, sent, "still remembered");
        assert_eq!(ask("tt0").await, sent + 1, "the oldest is not");
    }
}
