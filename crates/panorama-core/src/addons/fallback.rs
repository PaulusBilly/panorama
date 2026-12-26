//! Asking addons in order of preference for something one of them is enough for.

use std::time::Duration;

use futures::{StreamExt, stream::FuturesUnordered};
use stremio_core::types::addon::ResourcePath;
use tokio::time::{Instant, sleep_until};

use super::{AddonClient, FailureKind, Installation, RESOURCE_SECONDS, sanitize};

/// How long an addon may say nothing before the next one is asked as well.
const HEAD_START: Duration = Duration::from_secs(2);

/// How long an addon keeps its precedence: a less preferred answer waits until every addon before
/// it has had this long. Addons that merge others often need three to five seconds, and what
/// is shown first stays, so theirs is worth a moment; one that hangs costs no more than this.
const PRECEDENCE: Duration = Duration::from_secs(5);

/// Most addons asked at once: a good one behind five that hang is still asked in ten seconds,
/// while an account full of dead ones doesn't open a connection to each.
const AT_ONCE: usize = 6;

impl AddonClient {
    /// The first good answer to `plan`, a list of requests by preference, and its place there.
    /// `read` tells whether the answer to the request at a place is good.
    ///
    /// The next addon is asked once the last one asked has failed or been silent for
    /// [`HEAD_START`], except that the first `patient` requests each run alone to their end. The
    /// rest are cancelled when an answer is chosen. One that is silent is asked nothing more
    /// until it answers, and one that timed out nothing more at all.
    pub(super) async fn first_good<T>(
        &self,
        plan: &[(Installation, ResourcePath)],
        patient: usize,
        read: impl Fn(usize, sanitize::Response) -> Result<T, FailureKind>,
    ) -> Result<(usize, T), FailureKind> {
        let mut waiting = (0..plan.len()).collect::<Vec<_>>();
        // The one waiting for its turn on the network, whose time starts when it gets it.
        let mut turn = FuturesUnordered::new();
        let mut requests = FuturesUnordered::new();
        let mut running = Vec::<(usize, Instant)>::new();
        let mut best = None::<(usize, T)>;
        let mut failure = None::<(usize, FailureKind)>;
        loop {
            let now = Instant::now();
            let wake = if let Some((chosen, _)) = &best {
                running
                    .iter()
                    .filter(|(place, _)| place < chosen)
                    .map(|(_, asked)| *asked + PRECEDENCE)
                    .max()
                    .filter(|at| *at > now)
            } else {
                running
                    .last()
                    .map(|(_, asked)| *asked + HEAD_START)
                    .filter(|at| *at > now)
            };
            if wake.is_none()
                && let Some(best) = best
            {
                return Ok(best);
            }
            let alone = running.iter().any(|(place, _)| *place < patient);
            if best.is_none()
                && wake.is_none()
                && !alone
                && turn.is_empty()
                && running.len() < AT_ONCE
                && let Some(next) = waiting.iter().position(|place| {
                    let addon = &plan[*place].0.key;
                    !running
                        .iter()
                        .any(|(other, _)| plan[*other].0.key == *addon)
                })
            {
                let place = waiting.remove(next);
                turn.push(async move { (place, self.class.admit().await) });
            }
            if turn.is_empty() && running.is_empty() {
                return Err(failure.map_or(FailureKind::InvalidResponse, |(_, kind)| kind));
            }
            tokio::select! {
                biased;
                Some((place, answer)) = requests.next() => {
                    running.retain(|(other, _)| *other != place);
                    match answer {
                        Ok(answer) if best.as_ref().is_none_or(|(chosen, _)| place < *chosen) => {
                            best = Some((place, answer));
                            turn.clear();
                        }
                        Ok(_) => {}
                        Err(kind) => {
                            if kind == FailureKind::Timeout {
                                waiting.retain(|other| plan[*other].0.key != plan[place].0.key);
                            }
                            // Being offline explains the rest; otherwise the last in the list.
                            let weight =
                                |&(place, kind): &_| (kind == FailureKind::Offline, place);
                            failure = failure.into_iter().chain([(place, kind)]).max_by_key(weight);
                        }
                    }
                }
                Some((place, permit)) = turn.next() => {
                    running.push((place, Instant::now()));
                    let (addon, path) = &plan[place];
                    let read = &read;
                    requests.push(async move {
                        let _permit = permit;
                        let answer = self.admitted(addon, path.clone(), RESOURCE_SECONDS).await;
                        (place, answer.and_then(|response| read(place, response)))
                    });
                }
                () = sleep_until(wake.unwrap_or(now)), if wake.is_some() => {}
            }
        }
    }
}
