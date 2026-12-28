//! A source opened ahead of Play, and what a player takes over from it.
use super::*;
use crate::media::fetch::MediaResolver;
use futures::future::BoxFuture;
use std::sync::atomic::AtomicUsize;

/// Counts how often it is asked, and knows no better link than the first.
#[derive(Default)]
struct Asked(AtomicUsize);
impl MediaResolver for Asked {
    fn resolve(&self, source: MediaSource) -> BoxFuture<'static, Result<MediaSource, MediaError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(source) })
    }
}

async fn play(proxy: &mut MediaProxy, resolver: Option<Arc<dyn MediaResolver>>) -> SessionHandle {
    proxy
        .create_session_with_resolver(Fixture::source(), resolver)
        .await
        .unwrap()
}

/// The app always plays with a resolver, so a warm-up that only served plays without one
/// would never be used.
#[tokio::test(start_paused = true)]
async fn a_player_with_a_resolver_takes_the_preload_over_and_renews_its_link() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, old) = drive(setup(&fixture)).await;
    drive(old.close()).await;
    assert!(drive(warm(&mut proxy)).await.ready);
    until(|| fixture.ranges().len() >= 4).await;
    let asked = Arc::new(Asked::default());
    let handle = drive(play(&mut proxy, Some(asked.clone()))).await;
    let last = fixture.0.bytes.len() as u64 - 1;
    assert_eq!(
        drive(read(&handle, 0, CHUNK_BYTES - 1)).await.unwrap(),
        fixture.0.bytes.slice(..CHUNK_BYTES as usize)
    );
    assert_eq!(fixture.0.opening.load(Ordering::SeqCst), 1, "one probe");
    assert_eq!(asked.0.load(Ordering::SeqCst), 0);
    // The one chunk the preload left out is refused, which only the player's resolver mends.
    lock(&fixture.0.faults).expire = Some(403);
    assert_eq!(
        drive(read(&handle, 0, last)).await.unwrap(),
        fixture.0.bytes
    );
    assert!(asked.0.load(Ordering::SeqCst) > 0);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn play_joins_a_preload_whose_source_has_not_answered_yet() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).delay = true;
    let (_dir, mut proxy, _) = drive(setup(&fixture)).await;
    let warming = proxy.warm(Fixture::source(), false).await.unwrap();
    let playing = async {
        let handle = play(&mut proxy, None).await;
        read(&handle, 0, 65_535).await.unwrap()
    };
    let (warmed, bytes) = drive(async { tokio::join!(warming, playing) }).await;
    assert!(warmed.ready);
    assert_eq!(bytes, fixture.0.bytes.slice(..65_536));
    assert_eq!(fixture.0.opening.load(Ordering::SeqCst), 1);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_failed_preload_never_stands_in_the_way_of_play() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).failed = true;
    let (_dir, mut proxy, _) = drive(setup(&fixture)).await;
    assert!(!drive(warm(&mut proxy)).await.ready);
    lock(&fixture.0.faults).failed = false;
    let handle = drive(play(&mut proxy, None)).await;
    assert_eq!(
        drive(read(&handle, 0, 65_535)).await.unwrap(),
        fixture.0.bytes.slice(..65_536)
    );
    drive(proxy.close()).await;
}

/// Play joined a guess that was already lost, and must not be told the film is unreachable.
#[tokio::test(start_paused = true)]
async fn a_preload_that_fails_once_play_joined_it_is_tried_again_for_play() {
    let fixture = Fixture::new();
    {
        let mut faults = lock(&fixture.0.faults);
        faults.delay = true;
        faults.first_lost = true;
    }
    let (_dir, mut proxy, _) = drive(setup(&fixture)).await;
    let warming = proxy.warm(Fixture::source(), false).await.unwrap();
    let playing = async {
        until(|| fixture.0.opening.load(Ordering::SeqCst) == 1).await;
        let handle = play(&mut proxy, None).await;
        read(&handle, 0, 65_535).await
    };
    let (_, bytes) = drive(async { tokio::join!(warming, playing) }).await;
    assert_eq!(bytes.unwrap(), fixture.0.bytes.slice(..65_536));
    assert_eq!(fixture.0.opening.load(Ordering::SeqCst), 2);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_busy_host_is_asked_only_once_ahead_of_play() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).probe_throttle = true;
    let (_dir, mut proxy, _) = drive(setup(&fixture)).await;
    let result = drive(warm(&mut proxy)).await;
    assert_eq!(result.error, Some(MediaError::Status(503)));
    assert_eq!(fixture.ranges().len(), 1);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_film_that_resumes_further_in_loads_only_its_first_and_last_chunk() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, _) = drive(setup(&fixture)).await;
    let warming = proxy.warm(Fixture::source(), true).await.unwrap();
    assert!(drive(warming).await.ready);
    until(|| fixture.ranges().len() >= 2).await;
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(
        fixture.ranges(),
        [
            "bytes=0-2097151".to_owned(),
            format!("bytes=8388608-{}", fixture.0.bytes.len() - 1)
        ]
    );
    drive(proxy.close()).await;
}

/// Up Next preloads while an episode plays, whose report must not hear of another file.
#[tokio::test(start_paused = true)]
async fn what_a_preload_reports_waits_for_the_play_that_takes_it_over() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, _) = drive(setup(&fixture)).await;
    let events = record(&proxy);
    assert!(drive(warm(&mut proxy)).await.ready);
    assert!(lock(&events).is_empty());
    let _handle = drive(play(&mut proxy, None)).await;
    assert!(matches!(
        lock(&events).as_slice(),
        [
            MediaProxyEvent::Probe {
                result: ProbeResult::Ranged,
                ..
            },
            MediaProxyEvent::Warm { ready: true, .. }
        ]
    ));
    drive(proxy.close()).await;
}
