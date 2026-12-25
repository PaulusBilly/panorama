//! A link the host lends runs out like any other, and only the host can give another. The
//! player's proxy asks for one here; a host who no longer lends says so at once.
use super::{Role, service::Input};
use crate::services::Services;
use futures::future::BoxFuture;
use panorama_core::media::{
    MediaError,
    fetch::{MediaResolver, MediaSource},
};
use std::{
    sync::{PoisonError, Weak},
    time::Duration,
};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender, unbounded_channel};

/// How long the host may take. The proxy gives a whole refresh thirty seconds.
const ANSWER_WAIT: Duration = Duration::from_secs(20);

/// The party whose host lends what plays here. Weak, so leaving ends it.
pub struct Lender(pub(super) WeakUnboundedSender<Input>);

impl Lender {
    /// Whom a party just attached borrows from. A friend's is there from the start: after a
    /// rejoin, the link already playing may run out before the host has lent another.
    pub(super) fn attached(role: &Role, inputs: &UnboundedSender<Input>) -> Option<Self> {
        matches!(role, Role::Member).then(|| Self(inputs.downgrade()))
    }
}

impl Services {
    pub(super) fn set_lender(&self, lender: Option<Lender>) {
        *self.lender.lock().unwrap_or_else(PoisonError::into_inner) = lender;
    }
}

/// Asks the host for a fresh link to the film and video a lent one plays. There is nothing to
/// fall back on: the old link was the host's too.
pub(crate) struct LentResolver {
    pub services: Weak<Services>,
    pub film_id: String,
    pub video_id: String,
}

impl MediaResolver for LentResolver {
    fn resolve(&self, _: MediaSource) -> BoxFuture<'static, Result<MediaSource, MediaError>> {
        let film = (self.film_id.clone(), self.video_id.clone());
        let party = self.services.upgrade().and_then(|services| {
            let lender = services.lender.lock();
            let lender = lender.unwrap_or_else(PoisonError::into_inner);
            lender.as_ref()?.0.upgrade()
        });
        Box::pin(async move { ask(party.ok_or(MediaError::ResolverFailed)?, film).await })
    }
}

async fn ask(
    party: UnboundedSender<Input>,
    film: (String, String),
) -> Result<MediaSource, MediaError> {
    let (answer, mut answers) = unbounded_channel();
    let asked = party.send(Input::Renew { film, answer });
    // Leaving the party must not wait for this.
    drop(party);
    asked.map_err(|_| MediaError::ResolverFailed)?;
    let link = tokio::time::timeout(ANSWER_WAIT, answers.recv())
        .await
        .map_err(|_| MediaError::Timeout)?
        .flatten()
        .ok_or(MediaError::ResolverFailed)?;
    MediaSource::new(link.url.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use panorama_core::party::SharedLink;

    fn film() -> (String, String) {
        ("tt1".into(), "tt1:1:2".into())
    }

    #[tokio::test]
    async fn a_fresh_link_plays_and_a_refusal_ends_the_try() {
        let link = SharedLink {
            url: "https://cdn.example/token/film.mkv".parse().unwrap(),
            borrowed: true,
        };
        for given in [Some(link), None] {
            let (party, mut inputs) = unbounded_channel();
            let host = async {
                match inputs.recv().await {
                    Some(Input::Renew {
                        film: asked,
                        answer,
                    }) => {
                        assert_eq!(asked, film());
                        answer.send(given.clone()).unwrap();
                    }
                    other => panic!("{other:?}"),
                }
            };
            let (found, ()) = tokio::join!(ask(party, film()), host);
            match &given {
                Some(link) => assert_eq!(found.unwrap().as_str(), link.url.as_str()),
                None => assert!(matches!(found, Err(MediaError::ResolverFailed))),
            }
        }
    }

    #[tokio::test]
    async fn a_friend_can_renew_before_the_new_connection_lends_anything() {
        let (party, mut inputs) = unbounded_channel();
        let lender = Lender::attached(&Role::Member, &party).expect("a friend borrows");
        let host = async {
            assert!(matches!(inputs.recv().await, Some(Input::Renew { .. })));
        };
        let (found, ()) = tokio::join!(ask(lender.0.upgrade().unwrap(), film()), host);
        assert!(found.is_err(), "nobody answered");
        let role = Role::Host {
            invite: None,
            settings: Default::default(),
        };
        assert!(Lender::attached(&role, &party).is_none());
    }

    #[tokio::test]
    async fn a_party_that_ends_meanwhile_leaves_nobody_waiting() {
        let (party, mut inputs) = unbounded_channel();
        let ends = async {
            drop(inputs.recv().await);
            assert!(inputs.recv().await.is_none(), "asking keeps no party open");
        };
        let (found, ()) = tokio::join!(ask(party, film()), ends);
        assert!(matches!(found, Err(MediaError::ResolverFailed)));

        let (party, inputs) = unbounded_channel();
        drop(inputs);
        assert!(ask(party, film()).await.is_err());
    }
}
