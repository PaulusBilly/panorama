use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use futures::{
    FutureExt, StreamExt,
    future::{BoxFuture, Shared},
};
use image::DynamicImage;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, SemaphorePermit};
use url::Origin;

use crate::{
    guarded::{GuardedClient, GuardedError},
    net::{Class, Network, Priority},
};

use super::{
    DecodedImage, ImageError, ImageLoaderOptions, ImageRequest, ImageUrl, cache::Cache, decode,
    valid_url,
};

/// How many hosts can have all their downloads under way at once.
const HOSTS: usize = 3;
/// Originals in memory at once, from reading one off the disk until it is resized: enough to
/// keep every decoder busy. Nothing waits for the network while it holds one of these places,
/// so any number of loads can wait for a silent host without holding up what is on disk.
const ORIGINALS: usize = 6;

/// One load, and how much its callers want it.
struct Flight {
    image: Shared<BoxFuture<'static, Result<Arc<Original>, ImageError>>>,
    class: Class,
}

/// A decoded picture at its full size, and its place among the [`ORIGINALS`].
struct Original {
    image: DynamicImage,
    _room: OwnedSemaphorePermit,
}

/// Shareable loader. Concurrent requests for a URL share acquisition and decoding.
/// Dropping the last interested load future cancels a pending download or a decode that has
/// not started. Blocking work already running can finish, but clearing prevents older loads
/// reinserting.
#[derive(Clone)]
pub struct ImageLoader {
    inner: Arc<Inner>,
    flights: Arc<Mutex<HashMap<ImageUrl, Weak<Flight>>>>,
    network: Network,
}

struct Inner {
    cache: Arc<Cache>,
    client: GuardedClient,
    downloads: Downloads,
    originals: Arc<Semaphore>,
    /// Decoding and resizing at once: enough to fill a screen quickly, while leaving
    /// processors for drawing it.
    decodes: Arc<Semaphore>,
    options: ImageLoaderOptions,
    #[cfg(test)]
    before_read: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    tidying: Mutex<Option<std::thread::JoinHandle<Result<(), ImageError>>>>,
}

/// Places to download from, some for each host.
struct Downloads {
    each: usize,
    all: Semaphore,
    hosts: Mutex<HashMap<Origin, Weak<Semaphore>>>,
}

impl Downloads {
    fn new(each: usize) -> Self {
        Self {
            each,
            all: Semaphore::new(each.saturating_mul(HOSTS).min(Semaphore::MAX_PERMITS)),
            hosts: Mutex::default(),
        }
    }

    /// Waits for one of the host's places before one of all, so those waiting for a busy host
    /// keep nothing from the rest.
    async fn place(
        &self,
        host: Origin,
    ) -> Result<(OwnedSemaphorePermit, SemaphorePermit<'_>), ImageError> {
        let places = {
            let mut hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
            hosts.retain(|_, places| places.strong_count() != 0);
            hosts.get(&host).and_then(Weak::upgrade).unwrap_or_else(|| {
                let places = Arc::new(Semaphore::new(self.each));
                hosts.insert(host, Arc::downgrade(&places));
                places
            })
        };
        let own = places.acquire_owned().await;
        let own = own.map_err(|_| ImageError::Network)?;
        let any = self.all.acquire().await.map_err(|_| ImageError::Network)?;
        Ok((own, any))
    }
}

impl ImageLoader {
    /// Opens the cache and constructs an HTTPS-only, rustls HTTP client. What the cache holds is
    /// counted on a thread of its own afterwards, so a large one doesn't hold up the caller.
    /// Call off the UI thread; subsequent `load` and `clear` operations are async.
    pub fn new(options: ImageLoaderOptions) -> Result<Self, ImageError> {
        let client = GuardedClient::new(client_builder).map_err(|_| ImageError::Network)?;
        Self::from_client(options, client)
    }

    #[cfg(test)]
    pub(super) fn with_client(
        options: ImageLoaderOptions,
        client: GuardedClient,
    ) -> Result<Self, ImageError> {
        Self::from_client(options, client)
    }

    fn from_client(options: ImageLoaderOptions, client: GuardedClient) -> Result<Self, ImageError> {
        if options.max_concurrent == 0 || options.max_concurrent > Semaphore::MAX_PERMITS {
            return Err(ImageError::Cache);
        }
        let cache = Arc::new(Cache::new(&options)?);
        let tidied = Arc::clone(&cache);
        // Should it fail, the first picture added counts instead.
        let tidying = std::thread::Builder::new()
            .name("panorama-images".into())
            .spawn(move || tidied.tidy());
        #[cfg(not(test))]
        drop(tidying);
        Ok(Self {
            inner: Arc::new(Inner {
                cache,
                client,
                downloads: Downloads::new(options.max_concurrent),
                originals: Arc::new(Semaphore::new(ORIGINALS)),
                decodes: Arc::new(Semaphore::new(decoders())),
                options,
                #[cfg(test)]
                before_read: None,
                #[cfg(test)]
                tidying: Mutex::new(tidying.ok()),
            }),
            flights: Arc::new(Mutex::new(HashMap::new())),
            network: Network::default(),
        })
    }

    /// Makes downloads take turns with `network`'s other requests: loads as visible, warming
    /// as speculative until something loads the same image.
    pub fn on(self, network: Network) -> Self {
        Self { network, ..self }
    }

    #[cfg(test)]
    pub(super) fn before_read(&mut self, hook: Arc<dyn Fn() + Send + Sync>) {
        Arc::get_mut(&mut self.inner).unwrap().before_read = Some(hook);
    }

    /// Waits for the count started by opening the cache.
    #[cfg(test)]
    pub(super) fn tidied(&self) {
        let tidying = self.inner.tidying.lock().unwrap().take();
        tidying.unwrap().join().unwrap().unwrap();
    }

    #[cfg(test)]
    pub(super) fn on_blocked_lock(&self, hook: Box<dyn FnOnce() + Send>) {
        self.inner.cache.on_blocked_lock(hook);
    }

    /// Loads from disk first, otherwise downloads, verifies, and caches originals.
    /// Decoding and aspect-preserving downscaling always run on blocking workers.
    pub async fn load(&self, request: ImageRequest) -> Result<DecodedImage, ImageError> {
        self.load_as(request, Priority::Visible).await
    }

    /// Like [`Self::load`]. [`Priority::Selected`], for what the user just opened, downloads at
    /// once instead of after the pictures already waiting.
    pub async fn load_as(
        &self,
        request: ImageRequest,
        priority: Priority,
    ) -> Result<DecodedImage, ImageError> {
        if request.target.max_width == 0 || request.target.max_height == 0 {
            return Err(ImageError::Decode);
        }
        let request = ImageRequest {
            url: request.url.sized(request.target.max_width),
            ..request
        };
        let flight = self.flight(request.url, priority);
        let image = flight.image.clone().await?;
        self.inner
            .decoding(move || decode::resize(&image.image, request.target))
            .await
    }

    /// Brings the original a `width`-pixel slot will ask for onto the disk, so loading it later
    /// needs no download. One already there costs a file check.
    pub async fn warm(&self, url: &ImageUrl, width: u32) -> Result<(), ImageError> {
        let url = url.sized(width);
        let cache = Arc::clone(&self.inner.cache);
        let key = Cache::key(&url);
        let there = tokio::task::spawn_blocking(move || cache.contains(&key))
            .await
            .map_err(|_| ImageError::Cache)??;
        if !there {
            let flight = self.flight(url, Priority::Speculative);
            flight.image.clone().await?;
        }
        Ok(())
    }

    /// Joins the load of `url` under way, making it at least this important, or starts it.
    fn flight(&self, url: ImageUrl, priority: Priority) -> Arc<Flight> {
        {
            let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
            flights.retain(|_, flight| flight.strong_count() != 0);
            if let Some(flight) = flights.get(&url).and_then(Weak::upgrade) {
                flight.class.raise(priority);
                flight
            } else {
                let inner = Arc::clone(&self.inner);
                let local_generation = inner.cache.local_generation();
                let wanted = url.clone();
                let class = self.network.class(priority);
                let turn = class.clone();
                let image = async move { inner.acquire(wanted, local_generation, turn).await }
                    .boxed()
                    .shared();
                let flight = Arc::new(Flight { image, class });
                flights.insert(url, Arc::downgrade(&flight));
                flight
            }
        }
    }

    /// Removes cached files and invalidates inserts from loads started before clear.
    /// The sibling coordination file is retained; the cache directory is emptied.
    pub async fn clear(&self) -> Result<(), ImageError> {
        {
            let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
            self.inner.cache.invalidate();
            flights.clear();
        }
        let cache = Arc::clone(&self.inner.cache);
        tokio::task::spawn_blocking(move || cache.clear())
            .await
            .map_err(|_| ImageError::Cache)?
    }
}

/// Half the processors, between one and four.
fn decoders() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| (cores.get() / 2).clamp(1, 4))
}

impl Inner {
    /// Runs `work` on a blocking worker once a decoding slot is free. The slot stays taken until
    /// the work is done, even if its caller has gone.
    async fn decoding<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, ImageError> + Send + 'static,
    ) -> Result<T, ImageError> {
        let slot = Arc::clone(&self.decodes)
            .acquire_owned()
            .await
            .map_err(|_| ImageError::Decode)?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            work()
        })
        .await
        .map_err(|_| ImageError::Decode)?
    }

    /// Waits for room to hold one more original.
    async fn room(&self) -> Result<OwnedSemaphorePermit, ImageError> {
        let originals = Arc::clone(&self.originals);
        originals
            .acquire_owned()
            .await
            .map_err(|_| ImageError::Decode)
    }

    async fn acquire(
        &self,
        url: ImageUrl,
        local_generation: u64,
        class: Class,
    ) -> Result<Arc<Original>, ImageError> {
        let key = Cache::key(&url);
        let cache = Arc::clone(&self.cache);
        let read_key = key.clone();
        #[cfg(test)]
        let before_read = self.before_read.clone();
        // Kept by the work itself, which goes on when its caller has gone.
        let room = self.room().await?;
        let (cached, generation) = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(hook) = before_read {
                hook();
            }
            // A cache that can't be read costs a download, not the picture.
            let (bytes, generation) = match cache.read(&read_key) {
                Ok((bytes, generation)) => (bytes, Some(generation)),
                Err(_) => (None, None),
            };
            (bytes.map(|bytes| (bytes, room)), generation)
        })
        .await
        .map_err(|_| ImageError::Cache)?;
        if let Some((bytes, room)) = cached {
            let cache = Arc::clone(&self.cache);
            let read_key = key.clone();
            let image = self
                .decoding(move || match decode::decode(&bytes) {
                    Ok(image) => Ok(Some(Arc::new(Original { image, _room: room }))),
                    Err(_) => {
                        let _ = cache.discard(&read_key, &bytes);
                        Ok(None)
                    }
                })
                .await?;
            if let Some(image) = image {
                return Ok(image);
            }
        }
        let turn = class.admit().await;
        let place = tokio::select! {
            biased;
            () = class.selected() => None,
            place = self.downloads.place(url.0.origin()) => Some(place?),
        };
        let bytes = tokio::time::timeout(self.options.timeout, self.fetch(url))
            .await
            .map_err(|_| ImageError::Timeout)??;
        drop(turn);
        // The place goes last, so no more downloads finish than there is room for.
        let room = self.room().await?;
        drop(place);
        let cache = Arc::clone(&self.cache);
        let (image, bytes) = self
            .decoding(move || {
                let image = decode::decode(&bytes)?;
                Ok((Arc::new(Original { image, _room: room }), bytes))
            })
            .await?;
        // On a full disk it is downloaded again next time, and shown all the same.
        if let Some(generation) = generation {
            let _ = tokio::task::spawn_blocking(move || {
                cache.insert(&key, &bytes, generation, local_generation)
            })
            .await;
        }
        Ok(image)
    }

    /// Requests `url` and at most five redirects after it, each checked before it is asked for.
    async fn follow(&self, mut url: reqwest::Url) -> Result<reqwest::Response, ImageError> {
        for _ in 0..=5 {
            let response = self
                .client
                .send(&url, |client| client.get(url.clone()))
                .await
                .map_err(network_error)?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            let next = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|location| location.to_str().ok())
                .and_then(|location| url.join(location).ok())
                .filter(valid_url);
            url = next.ok_or(ImageError::Network)?;
        }
        Err(ImageError::Network)
    }

    async fn fetch(&self, url: ImageUrl) -> Result<Vec<u8>, ImageError> {
        let response = self.follow(url.0).await?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(ImageError::Network);
        }
        let cap = self.options.max_body_bytes;
        if response.content_length().is_some_and(|size| size > cap) {
            return Err(ImageError::TooLarge);
        }
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(network_error)?;
            if (bytes.len() as u64).saturating_add(chunk.len() as u64) > cap {
                return Err(ImageError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

pub(super) fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        // Some image hosts refuse a request with no User-Agent.
        .user_agent(crate::http::USER_AGENT)
        // Image URLs can carry addon tokens; never forward them to a redirect target.
        .referer(false)
        .https_only(true)
}

fn network_error(error: impl Into<GuardedError>) -> ImageError {
    if error.into().is_timeout() {
        ImageError::Timeout
    } else {
        ImageError::Network
    }
}
