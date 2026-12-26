use super::*;
use tokio::time::Instant;

/// Silent for longer than anyone waits.
const HUNG: u64 = 100;

fn meta(name: &str) -> Reply {
    Reply::json(json!({"meta":movie("tt1", name)}))
}

/// Addons `0.test`, `1.test`…, the nth answering `tt1` with its host's name after `seconds[n]`.
fn metas(fake: &Fake, seconds: &[u64]) -> Vec<Descriptor> {
    let answer = |(n, seconds): (usize, &u64)| {
        let host = format!("{n}.test");
        fake.set(&host, "meta", "tt1", meta(&host).delayed(*seconds));
        home_addon(&host)
    };
    seconds.iter().enumerate().map(answer).collect()
}

/// An addon with `count` movie catalogs, each answering `reply`.
fn shelves(fake: &Fake, host: &str, count: usize, reply: &Reply) -> Descriptor {
    let ids = (0..count).map(|n| format!("c{n}")).collect::<Vec<_>>();
    for id in &ids {
        fake.set(host, "catalog", id, reply.clone());
    }
    let catalogs = ids
        .iter()
        .map(|id| json!({"id":id,"type":"movie","name":"M"}))
        .collect::<Vec<_>>();
    addon(host, host, json!(catalogs), json!(["catalog"]), Value::Null)
}

/// Every event and when it came, by the simulated clock.
async fn timed<T>(
    mut events: impl futures::Stream<Item = ResourceEvent<T>> + Unpin,
) -> Vec<(u64, ResourceEvent<T>)> {
    let start = Instant::now();
    let mut all = vec![];
    while let Some(event) = events.next().await {
        all.push((start.elapsed().as_secs(), event));
    }
    all
}

/// When the title came and from which addon, given how long each takes.
async fn details_from(seconds: &[u64]) -> (u64, String, Fake) {
    let fake = Fake::default();
    let addons = metas(&fake, seconds);
    let client = client(&fake).await;
    let events = timed(client.details(&addons, Kind::Movie, "tt1", None)).await;
    let [(at, ResourceEvent::Fresh(film))] = events.as_slice() else {
        panic!("expected one answer, got {events:?}");
    };
    let base = client.metadata_base(&addons, Kind::Movie, "tt1").await;
    let base = base.as_ref().and_then(url::Url::host_str);
    assert_eq!(base, Some(film.name.as_str()), "what is shown is kept");
    assert_eq!(fake.active.load(Ordering::SeqCst), 0);
    (*at, film.name.clone(), fake)
}

#[tokio::test(start_paused = true)]
async fn silent_addons_hold_a_title_back_two_seconds_each() {
    for (hung, seconds) in [(0, 1), (1, 5), (2, 7), (3, 9), (5, 13)] {
        let (at, from, fake) = details_from(&[vec![HUNG; hung], vec![1]].concat()).await;
        assert_eq!((at, from), (seconds, format!("{hung}.test")));
        assert_eq!(fake.hosts().len(), hung + 1);
    }
    let (at, from, fake) = details_from(&[vec![HUNG; 49], vec![1]].concat()).await;
    assert_eq!(from, "49.test");
    assert!(at < 150, "49 silent addons took {at} s");
    assert_eq!(fake.maximum.load(Ordering::SeqCst), 6);
}

#[tokio::test(start_paused = true)]
async fn a_slow_preferred_addon_wins_for_five_seconds() {
    for (slow, seconds, from) in [(3, 3, "0.test"), (4, 4, "0.test"), (6, 5, "1.test")] {
        let (at, shown, fake) = details_from(&[slow, 0]).await;
        assert_eq!((at, shown.as_str()), (seconds, from));
        assert_eq!(fake.hosts(), ["0.test", "1.test"]);
    }
    // One that answers within its head start is the only one asked.
    assert_eq!(details_from(&[1, 0]).await.2.hosts(), ["0.test"]);
}

#[tokio::test(start_paused = true)]
async fn failures_are_told_quickly() {
    for (reply, seconds, kind) in [
        (Reply::error(FailureKind::Offline), 0, FailureKind::Offline),
        (Reply::error(FailureKind::Network), 0, FailureKind::Network),
        (meta("Late").delayed(HUNG), 25, FailureKind::Timeout),
    ] {
        let fake = Fake::default();
        let addons = metas(&fake, &[0; 5]);
        let hosts = (0..5).map(|n| format!("{n}.test"));
        for host in hosts.chain(["v3-cinemeta.strem.io".into()]) {
            fake.set(&host, "meta", "tt1", reply.clone());
        }
        let client = client(&fake).await;
        let events = timed(client.details(&addons, Kind::Movie, "tt1", None)).await;
        assert_eq!(events, [(seconds, ResourceEvent::Failed(kind))]);
        assert_eq!(fake.hosts().len(), 6);
    }
}

/// With a page on screen there is no hurry, and it should not change to another addon's; a
/// guess would only keep the wrong addon's answer for when the page opens.
#[tokio::test(start_paused = true)]
async fn a_shown_title_or_a_guess_waits_for_the_preferred_addon() {
    use crate::net::{Network, Priority};
    let fake = Fake::default();
    let addons = metas(&fake, &[8, 0]);
    let client = client(&fake).await;
    let guess = client.at(Network::default().class(Priority::Speculative));
    let events = timed(guess.details(&addons, Kind::Movie, "tt1", None)).await;
    assert!(matches!(&events[..], [(8, ResourceEvent::Fresh(film))] if film.name == "0.test"));
    let events = timed(client.details(&addons, Kind::Movie, "tt1", None)).await;
    assert!(matches!(
        &events[..],
        [(0, ResourceEvent::CacheHit(_)), (8, ResourceEvent::Fresh(film))] if film.name == "0.test"
    ));
    assert_eq!(fake.hosts(), ["0.test", "0.test"]);
}

#[tokio::test(start_paused = true)]
async fn dropping_the_stream_cancels_every_addon() {
    let fake = Fake::default();
    let addons = metas(&fake, &[HUNG; 5]);
    let client = client(&fake).await;
    let events = client.details(&addons, Kind::Movie, "tt1", None);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(fake.active.load(Ordering::SeqCst), 3);
    drop(events);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(fake.active.load(Ordering::SeqCst), 0);
    assert_eq!(fake.hosts().len(), 3);
}

/// While a film starts, requests wait their turn, and that wait is not the addon's silence.
#[tokio::test(start_paused = true)]
async fn the_head_start_begins_when_the_request_may_go() {
    use crate::net::{Network, Priority};
    let fake = Fake::default();
    let addons = metas(&fake, &[HUNG, 0]);
    let network = Network::default();
    let _play = network.play();
    let busy = network.class(Priority::Visible).admit().await;
    let client = client(&fake).await.at(network.class(Priority::Visible));
    let _events = client.details(&addons, Kind::Movie, "tt1", None);
    // The first goes after two seconds in line.
    tokio::time::sleep(Duration::from_secs(3)).await;
    drop(busy);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(fake.hosts(), ["0.test"]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fake.hosts(), ["0.test", "1.test"]);
}

#[tokio::test(start_paused = true)]
async fn a_silent_addon_is_not_asked_for_each_of_its_catalogs() {
    for count in [1, 20] {
        let fake = Fake::default();
        let late = page("tt1", "Late").delayed(HUNG);
        let addons = [
            shelves(&fake, "hung.test", count, &late),
            shelves(&fake, "good.test", 1, &page("tt2", "Good").delayed(1)),
        ];
        let client = client(&fake).await;
        // What the app passes when the user picked nothing.
        let unset = client.catalogs(&addons).into_iter().next();
        let events = timed(client.catalog(&addons, unset)).await;
        assert!(matches!(
            &events[..],
            [(5, ResourceEvent::Fresh(page))] if page.items[0].name == "Good"
        ));
        assert_eq!(fake.hosts(), ["hung.test", "good.test"]);
        assert_eq!(fake.active.load(Ordering::SeqCst), 0);

        // With nothing else answering either, the failure comes without asking for the rest.
        fake.set("good.test", "catalog", "c0", late.clone());
        fake.set("v3-cinemeta.strem.io", "catalog", "top", late);
        client.store.clear_on_sign_out().unwrap();
        let events = timed(client.catalog(&addons, None)).await;
        let timeout = ResourceEvent::Failed(FailureKind::Timeout);
        assert_eq!(events, [(19, timeout)]);
    }
}

/// An addon that fails at once isn't silent: its other catalogs still come before the next
/// addon's.
#[tokio::test(start_paused = true)]
async fn an_addon_that_answers_keeps_its_place_for_its_other_catalogs() {
    for (seconds, asked) in [
        (0, vec!["first.test", "first.test"]),
        (3, vec!["first.test", "second.test", "first.test"]),
    ] {
        let fake = Fake::default();
        let first = shelves(&fake, "first.test", 2, &page("tt1", "First"));
        let failed = Reply::error(FailureKind::Network).delayed(seconds);
        fake.set("first.test", "catalog", "c0", failed);
        let hung = page("tt2", "Second").delayed(HUNG);
        let addons = [first, shelves(&fake, "second.test", 1, &hung)];
        let client = client(&fake).await;
        let events = client.catalog(&addons, None).collect::<Vec<_>>().await;
        assert_eq!(fresh_page(&events).items[0].name, "First");
        assert_eq!(fake.hosts(), asked);
    }
}

#[tokio::test(start_paused = true)]
async fn a_catalog_the_user_picked_is_not_replaced_while_it_may_answer() {
    let fake = Fake::default();
    let slow = page("tt2", "Picked").delayed(12);
    let addons = [
        shelves(&fake, "first.test", 1, &page("tt1", "First")),
        shelves(&fake, "second.test", 1, &slow),
    ];
    let client = client(&fake).await;
    let picked = client.catalogs(&addons).pop();
    let events = timed(client.catalog(&addons, picked.clone())).await;
    assert!(matches!(
        &events[..],
        [(12, ResourceEvent::Fresh(page))] if page.items[0].name == "Picked"
    ));
    assert_eq!(fake.hosts(), ["second.test"]);
    client.store.clear_on_sign_out().unwrap();
    fake.set("second.test", "catalog", "c0", slow.delayed(HUNG));
    let events = timed(client.catalog(&addons, picked)).await;
    assert!(matches!(
        &events[..],
        [(15, ResourceEvent::Fresh(page))] if page.items[0].name == "First"
    ));
}
