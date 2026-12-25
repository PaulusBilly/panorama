use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use futures::{
    FutureExt, StreamExt,
    future::{BoxFuture, Shared},
};
use image::DynamicImage;
use tokio::sync::Semaphore;

use crate::{
    guarded::{GuardedClient, GuardedError},
    net::{Class, Network, Priority},
};

use super::{
    DecodedImage, ImageError, ImageLoaderOptions, ImageRequest, ImageUrl, cache::Cache, decode,
    valid_url,
};

/// One load, and how much its callers want it.
struct Flight {
    image: Shared<BoxFuture<'static, Result<Arc<DynamicImage>, ImageError>>>,
    class: Class,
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
    downloads: Semaphore,
    /// Decoding and resizing at once: enough to fill a screen quickly, while leaving
    /// processors for drawing it.
    decodes: Arc<Semaphore>,
    options: ImageLoaderOptions,
    #[cfg(test)]
    before_read: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    tidying: Mutex<Option<std::thread::JoinHandle<Result<(), ImageError>>>>,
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
                downloads: Semaphore::new(options.max_concurrent),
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
        if request.target.max_width == 0 || request.target.max_height == 0 {
            return Err(ImageError::Decode);
        }
        let request = ImageRequest {
            url: request.url.sized(request.target.max_width),
            ..request
        };
        let flight = self.flight(request.url, Priority::Visible);
        let image = flight.image.clone().await?;
        self.inner
            .decoding(move || decode::resize(&image, request.target))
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

    async fn acquire(
        &self,
        url: ImageUrl,
        local_generation: u64,
        class: Class,
    ) -> Result<Arc<DynamicImage>, ImageError> {
        let key = Cache::key(&url);
        let cache = Arc::clone(&self.cache);
        let read_key = key.clone();
        #[cfg(test)]
        let before_read = self.before_read.clone();
        let (cached, generation) = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(hook) = before_read {
                hook();
            }
            cache.read(&read_key)
        })
        .await
        .map_err(|_| ImageError::Cache)??;
        if let Some(bytes) = cached {
            let cache = Arc::clone(&self.cache);
            let read_key = key.clone();
            let image = self
                .decoding(move || match decode::decode(&bytes) {
                    Ok(image) => Ok(Some(Arc::new(image))),
                    Err(_) => cache.discard(&read_key, &bytes).map(|()| None),
                })
                .await?;
            if let Some(image) = image {
                return Ok(image);
            }
        }
        let bytes = {
            let _turn = class.admit().await;
            let _permit = self
                .downloads
                .acquire()
                .await
                .map_err(|_| ImageError::Network)?;
            tokio::time::timeout(self.options.timeout, self.fetch(url))
                .await
                .map_err(|_| ImageError::Timeout)??
        };
        let cache = Arc::clone(&self.cache);
        let (image, bytes) = self
            .decoding(move || Ok((Arc::new(decode::decode(&bytes)?), bytes)))
            .await?;
        tokio::task::spawn_blocking(move || {
            cache.insert(&key, &bytes, generation, local_generation)
        })
        .await
        .map_err(|_| ImageError::Cache)??;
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
