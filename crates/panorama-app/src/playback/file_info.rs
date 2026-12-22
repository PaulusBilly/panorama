//! What subtitle addons are told about the file that plays, so they can answer with files made
//! for this very release.
use panorama_core::addons::{HASH_CHUNK, StreamSource, VideoFile, opensubtitles_hash};
use std::time::Duration;

/// Reading both ends through the local proxy is two small requests; a source too slow for
/// them gets the ordinary subtitles.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// What the addon already said about the stream: some send the hash and size themselves.
pub fn hints(source: &StreamSource) -> VideoFile {
    let hints = &source.stream.behavior_hints;
    VideoFile {
        hash: hints.video_hash.clone(),
        size: hints.video_size,
        filename: hints.filename.clone(),
    }
}

/// `hints`, with the hash and size read from the file through the local proxy at `url` when
/// the addon didn't give a hash. The proxy reads from its cache or the source, as it would
/// for the player.
pub async fn read(url: &str, mut hints: VideoFile) -> VideoFile {
    if hints.hash.is_some() {
        return hints;
    }
    if let Some((size, hash)) = hash(url).await {
        hints.size = Some(size);
        hints.hash = Some(hash);
    }
    hints
}

async fn hash(url: &str) -> Option<(u64, String)> {
    let client = reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .no_proxy()
        .timeout(READ_TIMEOUT)
        .build()
        .ok()?;
    let (head, size) = range(&client, url, 0).await?;
    let tail_start = size.checked_sub(HASH_CHUNK as u64)?;
    let (tail, _) = range(&client, url, tail_start).await?;
    Some((size, opensubtitles_hash(size, &head, &tail)?))
}

/// [`HASH_CHUNK`] bytes from `start`, and the file's whole size from `Content-Range`.
async fn range(client: &reqwest::Client, url: &str, start: u64) -> Option<(Vec<u8>, u64)> {
    let end = start + HASH_CHUNK as u64 - 1;
    let response = client
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
        .send()
        .await
        .ok()?;
    if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return None;
    }
    let size = total(
        response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)?
            .to_str()
            .ok()?,
    )?;
    let bytes = response.bytes().await.ok()?;
    (bytes.len() == HASH_CHUNK).then(|| (bytes.to_vec(), size))
}

/// The size in `bytes 0-65535/12345`.
fn total(content_range: &str) -> Option<u64> {
    content_range.rsplit_once('/')?.1.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_comes_from_content_range() {
        assert_eq!(total("bytes 0-65535/12909756"), Some(12_909_756));
        assert_eq!(total("bytes 0-65535/*"), None);
        assert_eq!(total("garbage"), None);
    }

    #[tokio::test]
    async fn both_ends_are_read_through_a_range_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let size = 3 * HASH_CHUNK;
        let file: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/film", listener.local_addr().unwrap());
        let served = file.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let file = served.clone();
                tokio::spawn(async move {
                    let mut request = vec![0u8; 4096];
                    let read = socket.read(&mut request).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..read]).to_lowercase();
                    let start: usize = request
                        .split("range: bytes=")
                        .nth(1)
                        .and_then(|rest| rest.split('-').next())
                        .and_then(|start| start.parse().ok())
                        .unwrap_or(0);
                    let end = (start + HASH_CHUNK).min(file.len());
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n",
                        end - start,
                        end - 1,
                        file.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&file[start..end]).await;
                });
            }
        });
        let read = read(&url, VideoFile::default()).await;
        let expected =
            opensubtitles_hash(size as u64, &file[..HASH_CHUNK], &file[size - HASH_CHUNK..]);
        assert_eq!(read.size, Some(size as u64));
        assert_eq!(read.hash, expected);
        // A hash the addon gave is kept, and nothing is read.
        let given = VideoFile {
            hash: Some("0123456789abcdef".into()),
            ..VideoFile::default()
        };
        assert_eq!(read_given(given.clone()).await, given);
    }

    async fn read_given(hints: VideoFile) -> VideoFile {
        read("http://127.0.0.1:9/never", hints).await
    }
}
