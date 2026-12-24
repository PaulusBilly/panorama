//! The host's book of who streams the file and who helps. Without network or clock: it answers
//! each event with what to send.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use iroh::EndpointId;

use super::wire::{Card, Generation, MediaDown, MediaUp, Route};
use crate::party::{ConnId, host::HOST_ID};

/// Media keys one person may show for one file. Each start of Panorama makes a new one.
const MAX_KEYS: usize = 32;

/// How the host sees one person in the party.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewer {
    pub member_id: u32,
    /// The host lets them stream the file.
    pub allowed: bool,
    /// They agreed and stream it.
    pub streams: bool,
    /// They pass chunks on to others.
    pub helps: bool,
}

pub(super) struct Directory {
    generation: Generation,
    host: Route,
    seats: BTreeMap<ConnId, Seat>,
    /// People the host decided about, by the key their party connection proves, so a new
    /// connection doesn't undo it.
    decided: BTreeMap<String, bool>,
    /// Who each member id was, kept after they leave, so stopping someone who just dropped
    /// out still counts.
    people: BTreeMap<u32, String>,
    /// Whose each media key is: the first to show it. Friends learn each other's keys, and
    /// nobody may use one of those to lock its owner out or let them back in.
    keys: HashMap<EndpointId, String>,
}

struct Seat {
    member_id: u32,
    who: String,
    allowed: bool,
    streaming: Option<Streaming>,
    /// The cards last sent, to send them only when they change.
    told: Option<Vec<Card>>,
}

struct Streaming {
    route: Route,
    /// Offered to pass chunks on.
    offers: bool,
    /// Has a working media connection to the host, without which it has nothing to pass on.
    reached: bool,
}

type Sends = Vec<(ConnId, MediaDown)>;

impl Directory {
    pub fn new(generation: Generation, host: Route) -> Self {
        Self {
            generation,
            host,
            seats: BTreeMap::new(),
            decided: BTreeMap::new(),
            people: BTreeMap::new(),
            keys: HashMap::new(),
        }
    }

    pub fn set_host_route(&mut self, route: Route) -> Sends {
        self.host = route;
        self.publish()
    }

    /// `who` is the key behind the party connection. Once the host has stopped streaming to
    /// anyone, someone new could be that person under another key, so they wait for the host too.
    pub fn joined(&mut self, conn: ConnId, member_id: u32, who: String) {
        let stopped_someone = self.decided.values().any(|allowed| !allowed);
        let allowed = *self.decided.get(&who).unwrap_or(&!stopped_someone);
        self.decided.entry(who.clone()).or_insert(allowed);
        self.people.insert(member_id, who.clone());
        self.seats.insert(
            conn,
            Seat {
                member_id,
                who,
                allowed,
                streaming: None,
                told: None,
            },
        );
    }

    pub fn left(&mut self, conn: ConnId) -> Sends {
        self.seats.remove(&conn);
        self.publish()
    }

    /// What `conn` asked for. Digests and renewals are answered by whoever holds the file.
    pub fn message(&mut self, conn: ConnId, msg: &MediaUp) -> Sends {
        match msg {
            MediaUp::Accept {
                generation,
                route,
                helps,
            } => {
                let Some(seat) = self.seats.get(&conn) else {
                    return Vec::new();
                };
                let allowed = seat.allowed && *generation == self.generation;
                let theirs = allowed && self.claim(route.id, conn);
                let Some(seat) = self.seats.get_mut(&conn).filter(|_| theirs) else {
                    return vec![(
                        conn,
                        MediaDown::Revoked {
                            generation: *generation,
                        },
                    )];
                };
                let reached = seat
                    .streaming
                    .as_ref()
                    .is_some_and(|s| s.reached && s.route.id == route.id);
                seat.streaming = Some(Streaming {
                    route: route.clone(),
                    offers: *helps,
                    reached,
                });
                // They may have lost the last list with their connection.
                seat.told = None;
            }
            MediaUp::Leave { generation } if *generation == self.generation => {
                if let Some(seat) = self.seats.get_mut(&conn) {
                    seat.streaming = None;
                    seat.told = None;
                }
            }
            MediaUp::Leave { .. } | MediaUp::Renew { .. } | MediaUp::Digests { .. } => {
                return Vec::new();
            }
        }
        self.publish()
    }

    /// Whether `conn` streams this file with the host's leave.
    pub fn streams(&self, conn: ConnId, generation: Generation) -> bool {
        generation == self.generation
            && self
                .seats
                .get(&conn)
                .is_some_and(|seat| seat.allowed && seat.streaming.is_some())
    }

    /// Whether whoever is behind `conn` may stream as `id`: it is theirs or nobody's yet. An
    /// older connection of theirs that still holds it, one not yet known to be dead, gives way.
    fn claim(&mut self, id: EndpointId, conn: ConnId) -> bool {
        let Some(who) = self.seats.get(&conn).map(|seat| seat.who.clone()) else {
            return false;
        };
        let used = self.keys.values().filter(|owner| **owner == who).count();
        let theirs = match self.keys.get(&id) {
            Some(owner) => *owner == who,
            None => id != self.host.id && used < MAX_KEYS,
        };
        if theirs {
            self.keys.insert(id, who);
            for (_, seat) in self.seats.iter_mut().filter(|(other, _)| **other != conn) {
                if seat.streaming.as_ref().is_some_and(|s| s.route.id == id) {
                    seat.streaming = None;
                    seat.told = None;
                }
            }
        }
        theirs
    }

    /// The host lets the person `member_id` is or was stream, or stops them, on every
    /// connection they have and any later one.
    pub fn allow(&mut self, member_id: u32, allowed: bool) -> Sends {
        let Some(who) = self.people.get(&member_id) else {
            return Vec::new();
        };
        self.decided.insert(who.clone(), allowed);
        let mut sends = Vec::new();
        for (conn, seat) in self.seats.iter_mut().filter(|(_, seat)| seat.who == *who) {
            seat.allowed = allowed;
            if !allowed && seat.streaming.take().is_some() {
                seat.told = None;
                let generation = self.generation;
                sends.push((*conn, MediaDown::Revoked { generation }));
            }
        }
        sends.extend(self.publish());
        sends
    }

    /// The guests with a working media connection to the host.
    pub fn reached(&mut self, ids: &HashSet<EndpointId>) -> Sends {
        for streaming in self.seats.values_mut().filter_map(|s| s.streaming.as_mut()) {
            streaming.reached = ids.contains(&streaming.route.id);
        }
        self.publish()
    }

    /// Everyone the host itself sends the file to.
    pub fn guests(&self) -> Vec<Card> {
        self.seats.values().filter_map(Seat::card).collect()
    }

    pub fn viewers(&self) -> Vec<Viewer> {
        let mut seen = BTreeSet::new();
        self.seats
            .values()
            .filter(|seat| seen.insert(seat.member_id))
            .map(|seat| {
                let card = seat.card();
                Viewer {
                    member_id: seat.member_id,
                    allowed: seat.allowed,
                    streams: card.is_some(),
                    helps: card.is_some_and(|card| card.helps),
                }
            })
            .collect()
    }

    /// Tells each guest whom it may exchange the file with, where that changed. Two guests who
    /// only watch never learn each other's address.
    fn publish(&mut self) -> Sends {
        let guests = self.guests();
        let host = Card {
            member_id: HOST_ID,
            route: self.host.clone(),
            helps: true,
        };
        let generation = self.generation;
        let mut sends = Vec::new();
        for (conn, seat) in &mut self.seats {
            let Some(me) = seat.card() else {
                continue;
            };
            let peers = std::iter::once(&host)
                .chain(
                    guests
                        .iter()
                        .filter(|peer| peer.route.id != me.route.id && (peer.helps || me.helps)),
                )
                .cloned()
                .collect::<Vec<_>>();
            if seat.told.as_ref() != Some(&peers) {
                seat.told = Some(peers.clone());
                sends.push((*conn, MediaDown::Peers { generation, peers }));
            }
        }
        sends
    }
}

impl Seat {
    fn card(&self) -> Option<Card> {
        let streaming = self.streaming.as_ref().filter(|_| self.allowed)?;
        Some(Card {
            member_id: self.member_id,
            route: streaming.route.clone(),
            helps: streaming.offers && streaming.reached,
        })
    }
}
