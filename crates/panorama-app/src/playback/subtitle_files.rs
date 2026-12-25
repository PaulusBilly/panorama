//! Downloads each addon's subtitle once, for the player to show and the timing repair to read.
//!
//! A link may work only once, or only so often, so mpv is handed what was downloaded here from
//! the proxy that serves it the film.
use super::subtitle_timing::Deck;
use crate::services::Job;
use futures::FutureExt;
use panorama_core::{
    addons::SubtitleSource,
    media::{
        MediaError,
        fetch::{MediaFetch, MediaSource, small_file},
        fingerprint,
        proxy::{MAX_SUBTITLES, SessionHandle},
    },
    subtitle_sync::{Fingerprint, MAX_BYTES},
};
use panorama_mpv::{MpvError, Player, opens_as_subtitle};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    future::Future,
    sync::Arc,
    time::Duration,
};

/// How long a subtitle may take to download.
const PATIENCE: Duration = Duration::from_secs(20);
/// Most downloads at once: an addon can offer dozens of files.
const AT_ONCE: usize = 4;

/// What downloads subtitles, or `None` when there is no such thing.
pub(super) type Fetch = Option<Arc<dyn MediaFetch>>;

/// A subtitle as its addon sent it.
#[derive(Clone)]
pub(super) struct Held {
    pub(super) bytes: Arc<[u8]>,
    pub(super) digest: Fingerprint,
}

impl Held {
    pub(super) fn new(bytes: Vec<u8>) -> Self {
        Self {
            digest: fingerprint(&[&bytes]),
            bytes: bytes.into(),
        }
    }
}

pub(super) async fn download(fetch: &dyn MediaFetch, url: &str) -> Result<Held, MediaError> {
    let source = MediaSource::new(url)?;
    let bytes = small_file(fetch, source, MAX_BYTES, PATIENCE).await?;
    Ok(Held::new(bytes))
}

/// Has mpv load a subtitle through `serve`, or else through `open`, by its own address. Returns
/// its source, with the bytes if those are what mpv was given: the proxy limits how many it
/// takes, and so how many are kept. `None` when there is no use in waiting for it.
pub(super) fn deliver(
    downloaded: Result<Held, MediaError>,
    serve: impl FnOnce(&Held) -> Option<u64>,
    open: impl FnOnce() -> Option<u64>,
) -> Option<(u64, Option<Held>)> {
    match downloaded {
        Ok(held) => {
            if let Some(source) = serve(&held) {
                return Some((source, Some(held)));
            }
        }
        // mpv would wait on a silent host without end, and hold up the subtitles after it.
        Err(MediaError::Timeout) => return None,
        // Refused at once, as an addon on this computer or a compressed file is. mpv may take it.
        Err(_) => {}
    }
    Some((open()?, None))
}

/// The addons' files on their way.
#[derive(Default)]
pub(super) struct Downloads {
    waiting: VecDeque<SubtitleSource>,
    running: Vec<(SubtitleSource, Job<Result<Held, MediaError>>)>,
    /// Bytes downloaded so far.
    taken: usize,
}

impl Downloads {
    pub(super) fn add(&mut self, files: impl IntoIterator<Item = SubtitleSource>) {
        self.waiting.extend(files);
    }

    /// Files are still on their way.
    pub(super) fn busy(&self) -> bool {
        !(self.waiting.is_empty() && self.running.is_empty())
    }

    /// The files that arrived or failed since the last call, and starts the next ones. Must be
    /// called on the runtime. `known` finds one that is already here. Once the proxy could take
    /// no more, the rest are refused unasked.
    pub(super) fn poll<F>(
        &mut self,
        known: impl Fn(&SubtitleSource) -> Option<Held>,
        fetch: impl Fn() -> F,
    ) -> Vec<(SubtitleSource, Result<Held, MediaError>)>
    where
        F: Future<Output = Fetch> + Send + 'static,
    {
        let mut done = Vec::new();
        let mut at = 0;
        while at < self.running.len() {
            match (&mut self.running[at].1.0).now_or_never() {
                Some(result) => {
                    let (file, _) = self.running.remove(at);
                    let result = result.unwrap_or(Err(MediaError::Closed));
                    self.taken += result.as_ref().map_or(0, |held| held.bytes.len());
                    done.push((file, result));
                }
                None => at += 1,
            }
        }
        while self.running.len() < AT_ONCE {
            let Some(file) = self.waiting.pop_front() else {
                break;
            };
            if let Some(held) = known(&file) {
                self.taken += held.bytes.len();
                done.push((file, Ok(held)));
                continue;
            }
            // Each may turn out as large as is allowed.
            if self.taken + (self.running.len() + 1) * MAX_BYTES > MAX_SUBTITLES {
                if self.running.is_empty() {
                    done.push((file, Err(MediaError::MemoryBudget)));
                    continue;
                }
                self.waiting.push_front(file);
                break;
            }
            let (url, fetch) = (file.url.clone(), fetch());
            let work = async move {
                let fetch = fetch.await.ok_or(MediaError::Transport)?;
                download(fetch.as_ref(), url.as_str()).await
            };
            self.running.push((file, Job(tokio::spawn(work))));
        }
        done
    }
}

/// mpv, beside the proxy that serves it subtitles when there is one.
pub(super) struct Desk<'a> {
    pub(super) player: &'a Player,
    pub(super) session: Option<&'a SessionHandle>,
    /// The proxy's token for each subtitle it serves, by the source mpv knows it by.
    pub(super) served: &'a RefCell<HashMap<u64, String>>,
}

impl Desk<'_> {
    /// Has mpv load these bytes from the proxy. `None` when there is none, or it is full.
    pub(super) fn serve(&self, bytes: Arc<[u8]>, title: &str, lang: &str) -> Option<u64> {
        let session = self.session?;
        let (token, url) = session.register_subtitle(bytes).ok()?;
        match self.player.add_subtitle(&url, title, lang) {
            Ok(source) => {
                self.served.borrow_mut().insert(source, token);
                Some(source)
            }
            Err(_) => {
                session.remove_subtitle(&token);
                None
            }
        }
    }
}

impl Deck for Desk<'_> {
    fn select(&self, id: Option<i64>) -> Result<(), MpvError> {
        self.player.set_subtitle_track(id)
    }
    fn add(&self, text: &[u8], title: &str, lang: &str) -> Result<u64, MpvError> {
        if !opens_as_subtitle(text) {
            return Err(MpvError::InvalidArgument);
        }
        match self.serve(text.into(), title, lang) {
            Some(source) => Ok(source),
            None => self.player.add_subtitle_text(text, title, lang),
        }
    }
    fn remove(&self, id: i64) -> Result<(), MpvError> {
        self.player.remove_subtitle(id)
    }
    fn forget(&self, source: u64) {
        let token = self.served.borrow_mut().remove(&source);
        if let (Some(session), Some(token)) = (self.session, token) {
            session.remove_subtitle(&token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{StreamExt, future::BoxFuture};
    use panorama_core::media::fetch::{FetchRequest, FetchResponse};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Answers each address once, as a link that works a single time does.
    #[derive(Default)]
    struct Once(std::sync::Mutex<Vec<String>>, AtomicUsize);

    impl MediaFetch for Once {
        fn fetch(
            &self,
            source: MediaSource,
            _: FetchRequest,
        ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
            self.1.fetch_add(1, Ordering::SeqCst);
            let url = source.as_str().to_owned();
            let mut asked = self.0.lock().unwrap();
            let status = if asked.contains(&url) { 410 } else { 200 };
            asked.push(url.clone());
            Box::pin(async move {
                Ok(FetchResponse {
                    status,
                    headers: Default::default(),
                    body: futures::stream::iter([Ok(url.into_bytes().into())]).boxed(),
                    final_source: source,
                })
            })
        }
    }

    fn file(name: usize) -> SubtitleSource {
        SubtitleSource {
            url: format!("https://subs.invalid/{name}").parse().unwrap(),
            lang: "eng".into(),
            addon: "Addon".into(),
        }
    }

    #[tokio::test]
    async fn every_file_is_asked_for_once_and_only_a_few_at_a_time() {
        let once = Arc::new(Once::default());
        let fetch = || {
            let once: Arc<dyn MediaFetch> = once.clone();
            async move { Some(once) }
        };
        let held = Held::new(b"here already".to_vec());
        let known = |file: &SubtitleSource| (file.url.path() == "/0").then(|| held.clone());
        let mut downloads = Downloads::default();
        // The last one's address was used up by the one before it.
        downloads.add((0..8).chain([7]).map(file));
        let mut done = downloads.poll(known, fetch);
        assert_eq!(done.len(), 1, "one that is known needs no download");
        assert_eq!(downloads.running.len(), AT_ONCE);
        while done.len() < 9 {
            tokio::task::yield_now().await;
            done.extend(downloads.poll(known, fetch));
            assert!(downloads.running.len() <= AT_ONCE);
        }
        assert_eq!(once.1.load(Ordering::SeqCst), 8);
        assert_eq!(done.iter().filter(|(_, held)| held.is_err()).count(), 1);
        for (file, held) in done.iter().filter(|(file, _)| file.url.path() != "/0") {
            if let Ok(held) = held {
                assert_eq!(&*held.bytes, file.url.as_str().as_bytes());
            }
        }
    }

    #[tokio::test]
    async fn no_more_is_downloaded_than_the_proxy_could_take() {
        let once = Arc::new(Once::default());
        let fetch = || {
            let once: Arc<dyn MediaFetch> = once.clone();
            async move { Some(once) }
        };
        let mut downloads = Downloads {
            taken: MAX_SUBTITLES - MAX_BYTES,
            ..Default::default()
        };
        downloads.add((0..5).map(file));
        let mut done = downloads.poll(|_| None, fetch);
        assert_eq!((done.len(), downloads.running.len()), (0, 1));
        while done.len() < 5 {
            tokio::task::yield_now().await;
            done.extend(downloads.poll(|_| None, fetch));
        }
        assert_eq!(once.1.load(Ordering::SeqCst), 1);
        assert!(done[0].1.is_ok());
        let refused = |(_, held): &(SubtitleSource, Result<Held, MediaError>)| {
            matches!(held, Err(MediaError::MemoryBudget))
        };
        assert!(done[1..].iter().all(refused), "mpv is left to fetch these");
    }

    #[test]
    fn a_silent_host_is_not_asked_again_and_only_what_is_served_is_kept() {
        let held = || Ok(Held::new(b"text".to_vec()));
        let (served, opened) = (|_: &Held| Some(1), || Some(2));
        let kept = |found: Option<(u64, Option<Held>)>| {
            found.map(|(source, held)| (source, held.is_some()))
        };
        assert_eq!(kept(deliver(held(), served, opened)), Some((1, true)));
        assert_eq!(
            kept(deliver(held(), |_| None, opened)),
            Some((2, false)),
            "the proxy is full"
        );
        for quick in [
            MediaError::InvalidDestination,
            MediaError::Representation("File is compressed"),
            MediaError::MemoryBudget,
        ] {
            assert_eq!(kept(deliver(Err(quick), served, opened)), Some((2, false)));
        }
        let silent = deliver(Err(MediaError::Timeout), served, || {
            panic!("mpv would wait on it without end")
        });
        assert_eq!(kept(silent), None);
        assert_eq!(kept(deliver(held(), |_| None, || None)), None);
    }

    #[test]
    fn a_digest_follows_the_bytes() {
        let digest = |bytes: &[u8]| Held::new(bytes.to_vec()).digest;
        assert_eq!(digest(b"one"), digest(b"one"));
        assert_ne!(digest(b"one"), digest(b"two"));
    }
}
