use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    /// Resident bytes for this process, including shared pages.
    pub ram_bytes: Option<u64>,
    /// Local GPU memory charged to this process. On unified memory it can overlap RAM.
    pub gpu_bytes: Option<u64>,
}

#[cfg(any(windows, target_os = "macos"))]
#[allow(unsafe_code)]
mod native;
#[cfg(any(windows, target_os = "macos"))]
pub use native::memory;

#[cfg(not(any(windows, target_os = "macos")))]
pub fn memory() -> Memory {
    Memory::default()
}

const DOWNLOAD_BYTES: u64 = 10_000_000;

pub(crate) async fn speed() -> Result<f64, ()> {
    let client = panorama_core::http::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| ())?;
    let mut response = client
        .get(format!(
            "https://speed.cloudflare.com/__down?bytes={DOWNLOAD_BYTES}"
        ))
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| ())?;
    if response.status() != reqwest::StatusCode::OK
        || response
            .content_length()
            .is_some_and(|n| n != DOWNLOAD_BYTES)
    {
        return Err(());
    }
    let start = Instant::now();
    let mut bytes = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        bytes += chunk.len() as u64;
        if bytes > DOWNLOAD_BYTES {
            return Err(());
        }
    }
    mbps(bytes, start.elapsed()).ok_or(())
}

fn mbps(bytes: u64, elapsed: Duration) -> Option<f64> {
    (bytes == DOWNLOAD_BYTES && !elapsed.is_zero())
        .then(|| bytes as f64 * 8.0 / 1_000_000.0 / elapsed.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "downloads 10 MB from Cloudflare"]
    async fn live_speed_test() {
        let rate = speed().await.expect("Cloudflare speed test failed");
        assert!(rate.is_finite() && rate > 0.);
        println!("{rate:.1} Mbps");
    }

    #[test]
    fn only_a_complete_timed_transfer_yields_decimal_megabits_per_second() {
        let duration = Duration::from_millis(500);
        assert_eq!(mbps(DOWNLOAD_BYTES, duration), Some(160.));
        assert_eq!(mbps(DOWNLOAD_BYTES - 1, duration), None);
        assert_eq!(mbps(DOWNLOAD_BYTES + 1, duration), None);
        assert_eq!(mbps(DOWNLOAD_BYTES, Duration::ZERO), None);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn this_process_has_resident_pages() {
        assert!(memory().ram_bytes.is_some_and(|bytes| bytes > 0));
    }
}
