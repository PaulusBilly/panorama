//! Playback goes on through missing and changing validators, and stops only for other bytes.
use super::*;
use crate::media::fetch::{FetchRequest, FetchResponse, MediaFetch};
use futures::{StreamExt, future::BoxFuture};
use std::sync::atomic::{AtomicBool, AtomicUsize};

const TRANSFERS: [HttpTransfer; 2] = [HttpTransfer::Chunked, HttpTransfer::Adaptive];
/// What the fixture sends at a time, so what a cut transfer holds.
const PART: u64 = 65536;
/// Never in the fixture, whose bytes stay below 251.
const OTHER: u8 = 0xff;

/// The ETag a host sends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tag {
    Missing,
    Weak,
    /// Another one on every response, as from the servers of a CDN.
    PerResponse,
    /// Another one once a transfer was cut.
    AfterCut,
    /// One per link; the first link expires when a transfer is cut.
    PerLink,
    /// Always the same one.
    Steady,
}

/// How one response fails: the first past the opening chunk, unless it says otherwise.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cut {
    Never,
    BeforeAnyByte,
    AfterOnePart,
    /// Cut after one part, which belongs to another file.
    AfterOtherBytes,
    /// Every byte arrives, but the response never ends.
    NoEnd,
    /// The same with the bytes of another file.
    OtherBytesNoEnd,
    /// The opening chunk's, before enough of it arrived to identify the file.
    InsideOpening,
    /// The refreshed link's first answer, part way.
    InsideRefresh,
    /// The refreshed link's first answer comes a byte at a time.
    TricklingRefresh,
}

impl Cut {
    fn hits(self, range: &str) -> bool {
        let refresh = range == "bytes=0-4095";
        match self {
            Self::Never => false,
            Self::InsideOpening => range.starts_with("bytes=0-") && !refresh,
            Self::InsideRefresh | Self::TricklingRefresh => refresh,
            _ => !range.starts_with("bytes=0-"),
        }
    }
}

struct Host {
    fixture: Fixture,
    tag: Tag,
    cut: Cut,
    /// The refreshed link serves another file of the same size.
    replaced: bool,
    responses: AtomicUsize,
    cut_done: AtomicBool,
}
#[derive(Clone)]
struct Edges(Arc<Host>);
impl MediaFetch for Edges {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let host = self.0.clone();
        Box::pin(async move {
            assert!(!request.headers.contains_key("if-range"));
            let range = crate::media::range::header(&request.headers, "range")
                .unwrap()
                .to_owned();
            let was_cut = host.cut_done.load(Ordering::SeqCst);
            let mut response = host.fixture.fetch(source, request).await?;
            let fresh = response.final_source.as_str().contains("/new");
            let count = host.responses.fetch_add(1, Ordering::SeqCst);
            let tag = match host.tag {
                Tag::Missing => None,
                Tag::Weak => Some("W/\"v1\"".to_owned()),
                Tag::PerResponse => Some(format!("\"edge-{count}\"")),
                Tag::AfterCut => Some(format!("\"cut-{was_cut}\"")),
                Tag::PerLink => Some(format!("\"fresh-{fresh}\"")),
                Tag::Steady => Some("\"v1\"".to_owned()),
            };
            response.headers.remove("etag");
            if let Some(tag) = tag {
                response.headers.insert("etag", tag.parse().unwrap());
            }
            if host.replaced && fresh {
                response.body = Box::pin(
                    response
                        .body
                        .map(|part| part.map(|part| Bytes::from(vec![OTHER; part.len()]))),
                );
            }
            if host.cut.hits(&range)
                && response.status == 206
                && !host.cut_done.swap(true, Ordering::SeqCst)
            {
                if host.tag == Tag::PerLink {
                    lock(&host.fixture.0.faults).expire = Some(403);
                }
                let cut = futures::stream::once(async { Err(MediaError::Transport) });
                response.body = match host.cut {
                    Cut::AfterOnePart => Box::pin(response.body.take(1).chain(cut)),
                    Cut::AfterOtherBytes => Box::pin(
                        futures::stream::once(async {
                            Ok(Bytes::from(vec![OTHER; PART as usize]))
                        })
                        .chain(cut),
                    ),
                    Cut::NoEnd => Box::pin(response.body.chain(futures::stream::pending())),
                    Cut::OtherBytesNoEnd => Box::pin(
                        response
                            .body
                            .map(|part| part.map(|part| Bytes::from(vec![OTHER; part.len()])))
                            .chain(futures::stream::pending()),
                    ),
                    Cut::InsideOpening | Cut::InsideRefresh => Box::pin(
                        response
                            .body
                            .take(1)
                            .map(|part| part.map(|part| part.slice(..1000)))
                            .chain(cut),
                    ),
                    Cut::TricklingRefresh => Box::pin(
                        response
                            .body
                            .flat_map(|part| {
                                let part = part.unwrap();
                                futures::stream::iter(
                                    (0..part.len()).map(move |at| Ok(part.slice(at..at + 1))),
                                )
                            })
                            .then(|byte| async move {
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                byte
                            }),
                    ),
                    Cut::BeforeAnyByte | Cut::Never => Box::pin(cut),
                };
            }
            Ok(response)
        })
    }
}

/// A session on `fixture` that has asked for nothing yet.
async fn start(
    transfer: HttpTransfer,
    fixture: &Fixture,
    tag: Tag,
    cut: Cut,
    replaced: bool,
) -> (tempfile::TempDir, MediaProxy, SessionHandle) {
    let dir = tempfile::tempdir().unwrap();
    let mut options = ProxyOptions::default().with_transfer(transfer);
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    options.stall_timeout = Duration::from_millis(300);
    let fetch = Edges(Arc::new(Host {
        fixture: fixture.clone(),
        tag,
        cut,
        replaced,
        responses: AtomicUsize::new(0),
        cut_done: AtomicBool::new(false),
    }));
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fetch), None)
        .await
        .unwrap();
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    (dir, proxy, handle)
}

/// A session on `fixture` that already holds the start of the file, as a playing one does.
async fn open(
    transfer: HttpTransfer,
    fixture: &Fixture,
    tag: Tag,
    cut: Cut,
    replaced: bool,
) -> (tempfile::TempDir, MediaProxy, SessionHandle) {
    let (dir, proxy, handle) = start(transfer, fixture, tag, cut, replaced).await;
    handle.session.prepare().await.unwrap();
    until(|| lock(&handle.session.state).fingerprint.is_some()).await;
    (dir, proxy, handle)
}

fn refreshes(fixture: &Fixture) -> usize {
    let ranges = fixture.ranges();
    ranges
        .iter()
        .filter(|range| *range == "bytes=0-4095")
        .count()
}

async fn whole(handle: &SessionHandle, fixture: &Fixture) -> Result<Bytes, MediaError> {
    read(handle, 0, fixture.0.bytes.len() as u64 - 1).await
}

fn starts(fixture: &Fixture) -> Vec<u64> {
    fixture
        .ranges()
        .iter()
        .map(|range| {
            let range = range.strip_prefix("bytes=").unwrap();
            range.split_once('-').unwrap().0.parse().unwrap()
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_missing_weak_or_rotating_validator_never_interrupts_playback() {
    for transfer in TRANSFERS {
        for tag in [Tag::Missing, Tag::Weak, Tag::PerResponse] {
            for cut in [Cut::Never, Cut::BeforeAnyByte, Cut::AfterOnePart] {
                let case = format!("{transfer:?} {tag:?} {cut:?}");
                let fixture = Fixture::new();
                let (_dir, mut proxy, handle) =
                    drive(open(transfer, &fixture, tag, cut, false)).await;
                let bytes = drive(whole(&handle, &fixture)).await;
                assert!(
                    bytes.as_ref().is_ok_and(|bytes| *bytes == fixture.0.bytes),
                    "{case}: {:?}",
                    bytes.err()
                );
                assert_eq!(handle.stats().error, None, "{case}");
                // The link was never refreshed for it.
                assert_eq!(fixture.0.resolver_hits.load(Ordering::SeqCst), 1, "{case}");
                let starts = starts(&fixture);
                let count = |wanted: u64| starts.iter().filter(|start| **start == wanted).count();
                let (whole, overlapping) = match cut {
                    Cut::BeforeAnyByte => (2, 0),
                    Cut::AfterOnePart => (1, 1),
                    _ => (1, 0),
                };
                assert_eq!(count(CHUNK_BYTES), whole, "{case}: {starts:?}");
                assert_eq!(
                    count(CHUNK_BYTES + PART - 4096),
                    overlapping,
                    "{case}: {starts:?}"
                );
                drive(proxy.close()).await;
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_validator_that_changes_between_a_cut_and_its_resume_has_the_bytes_compared() {
    let resume = CHUNK_BYTES + PART;
    for transfer in TRANSFERS {
        for (tag, expected) in [
            // The first resume trusts the validator, and is asked again once it differs.
            (Tag::AfterCut, vec![0, CHUNK_BYTES, resume, resume - 4096]),
            // The first resume finds the link expired, and the fresh one is checked first.
            (Tag::PerLink, vec![0, CHUNK_BYTES, resume, 0, resume - 4096]),
        ] {
            let case = format!("{transfer:?} {tag:?}");
            // Only one chunk past the opening, so no other transfer notices the change first.
            let fixture = Fixture::sized(2 * CHUNK_BYTES as usize);
            let (_dir, mut proxy, handle) =
                drive(open(transfer, &fixture, tag, Cut::AfterOnePart, false)).await;
            let bytes = drive(whole(&handle, &fixture)).await;
            assert!(
                bytes.as_ref().is_ok_and(|bytes| *bytes == fixture.0.bytes),
                "{case}: {:?}",
                bytes.err()
            );
            assert_eq!(handle.stats().error, None, "{case}");
            assert_eq!(starts(&fixture), expected, "{case}");
            drive(proxy.close()).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_resume_that_finds_other_bytes_ends_the_session() {
    for transfer in TRANSFERS {
        for tag in [Tag::Missing, Tag::PerResponse, Tag::AfterCut, Tag::PerLink] {
            let case = format!("{transfer:?} {tag:?}");
            let fixture = Fixture::new();
            let (_dir, mut proxy, handle) =
                drive(open(transfer, &fixture, tag, Cut::AfterOtherBytes, false)).await;
            assert_eq!(
                drive(whole(&handle, &fixture)).await.err(),
                Some(MediaError::Representation("Media content changed")),
                "{case}"
            );
            assert!(handle.stats().representation_changed, "{case}");
            drive(proxy.close()).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_expired_link_is_replaced_by_one_with_the_same_size_and_opening_bytes() {
    for transfer in TRANSFERS {
        for tag in [Tag::Missing, Tag::PerResponse] {
            // 416 is how a host answers for a file that became shorter.
            for refusal in [400, 403, 410, 416] {
                let case = format!("{transfer:?} {tag:?} {refusal}");
                let fixture = Fixture::new();
                lock(&fixture.0.faults).expire = Some(refusal);
                let (_dir, mut proxy, handle) =
                    drive(open(transfer, &fixture, tag, Cut::Never, false)).await;
                let bytes = drive(whole(&handle, &fixture)).await;
                assert!(
                    bytes.as_ref().is_ok_and(|bytes| *bytes == fixture.0.bytes),
                    "{case}: {:?}",
                    bytes.err()
                );
                assert_eq!(handle.stats().error, None, "{case}");
                assert_eq!(fixture.0.resolver_hits.load(Ordering::SeqCst), 2, "{case}");
                assert_eq!(refreshes(&fixture), 1, "{case}: {:?}", fixture.ranges());
                drive(proxy.close()).await;
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_refreshed_link_to_another_file_is_refused() {
    for transfer in TRANSFERS {
        for tag in [Tag::Missing, Tag::PerResponse] {
            for (replaced, reason) in [
                (true, "Media identity changed"),
                (false, "Resolved media size changed"),
            ] {
                let case = format!("{transfer:?} {tag:?} {reason}");
                let fixture = Fixture::new();
                {
                    let mut faults = lock(&fixture.0.faults);
                    faults.expire = Some(403);
                    faults.changed_size = !replaced;
                }
                let (_dir, mut proxy, handle) =
                    drive(open(transfer, &fixture, tag, Cut::Never, replaced)).await;
                assert_eq!(
                    drive(whole(&handle, &fixture)).await.err(),
                    Some(MediaError::Representation(reason)),
                    "{case}"
                );
                assert!(handle.stats().representation_changed, "{case}");
                drive(proxy.close()).await;
            }
        }
    }
}

/// A file shorter than what identifies one is asked for, and compared, whole.
#[tokio::test(start_paused = true)]
async fn a_file_shorter_than_its_identity_can_be_refreshed() {
    let fixture = Fixture::sized(100);
    let (_dir, mut proxy, handle) = drive(open(
        HttpTransfer::Chunked,
        &fixture,
        Tag::Missing,
        Cut::Never,
        false,
    ))
    .await;
    drive(handle.session.reresolve(0)).await.unwrap();
    assert_eq!(fixture.ranges().last().unwrap(), "bytes=0-99");
    assert_eq!(
        drive(whole(&handle, &fixture)).await,
        Ok(fixture.0.bytes.clone())
    );
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_link_that_expires_before_the_opening_arrived_is_replaced_whatever_its_validator() {
    for transfer in TRANSFERS {
        let fixture = Fixture::new();
        let (_dir, mut proxy, handle) = drive(open(
            transfer,
            &fixture,
            Tag::PerLink,
            Cut::InsideOpening,
            false,
        ))
        .await;
        // The resume is refused, and after the refresh the 1000 bytes held are compared.
        drive(until(|| fixture.ranges().len() >= 4)).await;
        assert_eq!(starts(&fixture), [0, 1000, 0, 0], "{transfer:?}");
        assert_eq!(refreshes(&fixture), 1, "{transfer:?}");
        let bytes = drive(whole(&handle, &fixture)).await;
        assert!(
            bytes.as_ref().is_ok_and(|bytes| *bytes == fixture.0.bytes),
            "{transfer:?}: {:?}",
            bytes.err()
        );
        assert_eq!(handle.stats().error, None, "{transfer:?}");
        drive(proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn without_an_opening_the_validators_decide_only_once_later_bytes_arrived() {
    for transfer in TRANSFERS {
        for (later, expected) in [
            (false, Ok(())),
            (
                true,
                Err(MediaError::Representation("Media identity changed")),
            ),
        ] {
            let fixture = Fixture::new();
            let (_dir, mut proxy, handle) =
                drive(open(transfer, &fixture, Tag::PerLink, Cut::Never, false)).await;
            if later {
                drive(read(&handle, CHUNK_BYTES, CHUNK_BYTES + 99))
                    .await
                    .unwrap();
            }
            lock(&handle.session.state).fingerprint = None;
            assert_eq!(
                drive(handle.session.reresolve(0)).await,
                expected,
                "{transfer:?} {later}"
            );
            drive(proxy.close()).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_opening_that_differs_from_the_known_one_ends_the_session() {
    for transfer in TRANSFERS {
        let fixture = Fixture::new();
        let (_dir, mut proxy, handle) =
            drive(start(transfer, &fixture, Tag::Missing, Cut::Never, false)).await;
        drive(handle.session.prepare()).await.unwrap();
        // The opening chunk was dropped before it delivered, and a refresh met another file.
        {
            let mut state = lock(&handle.session.state);
            state.fingerprint = Some(Bytes::from(vec![OTHER; 4096]));
            let chunk = state.chunks.remove(&0).unwrap();
            state.chunk_order.clear();
            chunk.stop.send_replace(true);
        }
        assert_eq!(
            drive(whole(&handle, &fixture)).await.err(),
            Some(MediaError::Representation("Media content changed")),
            "{transfer:?}"
        );
        assert!(handle.stats().representation_changed, "{transfer:?}");
        drive(proxy.close()).await;
    }
}

/// Only the chunked transfer waits for a response to end.
#[tokio::test(start_paused = true)]
async fn a_whole_chunk_without_an_end_is_compared_before_it_completes() {
    for (cut, same) in [(Cut::NoEnd, true), (Cut::OtherBytesNoEnd, false)] {
        // The validator never changes, and still the bytes are compared.
        let fixture = Fixture::sized(2 * CHUNK_BYTES as usize);
        let (_dir, mut proxy, handle) = drive(open(
            HttpTransfer::Chunked,
            &fixture,
            Tag::Steady,
            cut,
            false,
        ))
        .await;
        let bytes = drive(whole(&handle, &fixture)).await;
        if same {
            assert!(bytes.is_ok_and(|bytes| bytes == fixture.0.bytes));
        } else {
            assert_eq!(
                bytes.err(),
                Some(MediaError::Representation("Media content changed"))
            );
        }
        assert_eq!(
            starts(&fixture),
            [0, CHUNK_BYTES, 2 * CHUNK_BYTES - 1 - 4096],
            "{cut:?}"
        );
        drive(proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_refresh_whose_opening_is_cut_or_trickles_is_asked_once_more() {
    for cut in [Cut::InsideRefresh, Cut::TricklingRefresh] {
        let fixture = Fixture::new();
        let (_dir, mut proxy, handle) = drive(open(
            HttpTransfer::Chunked,
            &fixture,
            Tag::Missing,
            cut,
            false,
        ))
        .await;
        assert_eq!(drive(handle.session.reresolve(0)).await, Ok(()), "{cut:?}");
        assert_eq!(refreshes(&fixture), 2, "{cut:?}");
        drive(proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_file_replaced_by_one_of_another_size_is_named_at_the_first_416() {
    for transfer in TRANSFERS {
        let fixture = Fixture::new();
        {
            let mut faults = lock(&fixture.0.faults);
            faults.expire = Some(416);
            faults.changed_size = true;
        }
        let (_dir, mut proxy, handle) =
            drive(open(transfer, &fixture, Tag::Missing, Cut::Never, false)).await;
        assert_eq!(
            drive(whole(&handle, &fixture)).await.err(),
            Some(MediaError::Representation("Resolved media size changed")),
            "{transfer:?}"
        );
        let starts = starts(&fixture);
        let asked = starts.iter().filter(|start| **start > 0).count();
        assert_eq!(asked, 1, "{transfer:?}: {starts:?}");
        drive(proxy.close()).await;
    }
}
