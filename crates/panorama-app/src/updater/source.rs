//! Where Velopack gets its feed and packages: the same HTTPS client as the rest of Panorama.
//! Velopack's own trusts a fixed list of certificates, so an update failed on every computer
//! whose antivirus or network inspects HTTPS, though Panorama itself worked there.
use super::Version;
use std::{io::Write, path::Path, time::Duration};
use tokio::runtime::Handle;
use url::Url;

/// A feed lists a few releases; far more than that is something else.
const MAX_FEED: u64 = 4 << 20;
/// For a package whose feed entry gives no size.
const MAX_PACKAGE: u64 = 1 << 30;
const CONNECT: Duration = Duration::from_secs(15);
/// How long a connection may send nothing. A slow download has no limit of its own.
const SILENCE: Duration = Duration::from_secs(30);

/// Fetches from one folder on a web server, and waits for the answer on the calling thread, so
/// never call it from async code.
#[derive(Clone)]
pub struct Packages {
    base: Url,
    client: reqwest::Client,
    runtime: Handle,
}

impl Packages {
    pub fn new(base: &str, runtime: Handle) -> Result<Self, String> {
        let builder = panorama_core::http::builder().https_only(true);
        Self::with(base, builder, runtime)
    }

    fn with(base: &str, builder: reqwest::ClientBuilder, runtime: Handle) -> Result<Self, String> {
        Ok(Self {
            base: Url::parse(base).map_err(|error| error.to_string())?,
            client: builder
                .user_agent(concat!("Panorama/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(CONNECT)
                .read_timeout(SILENCE)
                .redirect(reqwest::redirect::Policy::limited(5))
                .build()
                .map_err(|error| error.to_string())?,
            runtime,
        })
    }

    /// `name` under the base. The feed names the packages, so a name can't point elsewhere.
    fn url(&self, name: &str) -> Result<Url, String> {
        if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
            return Err("the feed names an unusable file".into());
        }
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| "the update address can't hold files")?
            .pop_if_empty()
            .push(name);
        Ok(url)
    }

    /// Hands `name` to `take` piece by piece, with the bytes so far and in total.
    fn get(
        &self,
        name: &str,
        limit: u64,
        mut take: impl FnMut(&[u8], u64, Option<u64>) -> Result<(), String>,
    ) -> Result<(), String> {
        let url = self.url(name)?;
        // The address a redirect leads to is signed, so errors leave it out.
        let plain = |error: reqwest::Error| error.without_url().to_string();
        self.runtime.block_on(async {
            let mut response = self
                .client
                .get(url)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(plain)?;
            let total = response.content_length();
            let mut got = 0;
            while let Some(piece) = response.chunk().await.map_err(plain)? {
                got += piece.len() as u64;
                if got > limit {
                    return Err(format!("{name} is larger than expected"));
                }
                take(&piece, got, total)?;
            }
            Ok(())
        })
    }

    pub fn feed(&self, channel: &str) -> Result<Vec<u8>, String> {
        let mut feed = Vec::new();
        self.get(
            &format!("releases.{channel}.json"),
            MAX_FEED,
            |piece, _, _| {
                feed.extend_from_slice(piece);
                Ok(())
            },
        )?;
        Ok(feed)
    }

    /// Saves the package `name` of `size` bytes, or of unknown size when 0, as `file`. `progress`
    /// hears each new percent. Velopack checks what arrived against the feed's checksum.
    pub fn save(
        &self,
        name: &str,
        size: u64,
        file: &Path,
        mut progress: impl FnMut(i16),
    ) -> Result<(), String> {
        if size > MAX_PACKAGE {
            return Err(format!("{name} is larger than any package"));
        }
        let limit = if size == 0 { MAX_PACKAGE } else { size };
        let mut output = std::fs::File::create(file).map_err(|error| error.to_string())?;
        let mut told = -1;
        self.get(name, limit, |piece, got, total| {
            output.write_all(piece).map_err(|error| error.to_string())?;
            let whole = if size == 0 { total.unwrap_or(0) } else { size };
            let percent = (got * 100).checked_div(whole).unwrap_or(0).min(100) as i16;
            if percent > told {
                told = percent;
                progress(percent);
            }
            Ok(())
        })?;
        output.sync_all().map_err(|error| error.to_string())
    }
}

/// What asking the feed for a newer version came to.
#[derive(Clone, Copy, Debug)]
pub enum Feed<'a> {
    Unreachable,
    /// The newest version it offers over this one, if any.
    Answered(Option<&'a str>),
}

/// Whether an update downloaded on an earlier run is still the one to install. With no answer
/// from the feed, an update in hand beats none. A feed that answers without it has withdrawn it,
/// or has something newer.
pub fn keep_pending(pending: &str, feed: Feed) -> bool {
    match feed {
        Feed::Unreachable => true,
        Feed::Answered(None) => false,
        Feed::Answered(Some(newest)) => match (Version::parse(pending), Version::parse(newest)) {
            (Some(pending), Some(newest)) => pending == newest,
            _ => pending == newest,
        },
    }
}

#[cfg(windows)]
impl velopack::sources::UpdateSource for Packages {
    fn get_release_feed(
        &self,
        channel: &str,
        _: &velopack::bundle::Manifest,
        _: &str,
    ) -> Result<velopack::VelopackAssetFeed, velopack::Error> {
        let feed = self.feed(channel).map_err(velopack::Error::Other)?;
        Ok(serde_json::from_slice(&feed)?)
    }

    fn download_release_entry(
        &self,
        asset: &velopack::VelopackAsset,
        file: &Path,
        progress: Option<std::sync::mpsc::Sender<i16>>,
    ) -> Result<(), velopack::Error> {
        self.save(&asset.FileName, asset.Size, file, |percent| {
            if let Some(progress) = &progress {
                let _ = progress.send(percent);
            }
        })
        .map_err(velopack::Error::Other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::mpsc,
    };

    /// Answers one request per response and sends the path of each.
    fn serve(responses: Vec<(&'static str, Vec<u8>)>) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/latest/download", listener.local_addr().unwrap());
        let (sender, asked) = mpsc::channel();
        std::thread::spawn(move || {
            for (head, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
                let _ = sender.send(first.split(' ').nth(1).unwrap().to_owned());
                let length = body.len();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {head}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(&body);
            }
        });
        (base, asked)
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
    }

    fn packages(base: &str, runtime: &tokio::runtime::Runtime) -> Packages {
        let builder = reqwest::Client::builder().no_proxy();
        Packages::with(base, builder, runtime.handle().clone()).unwrap()
    }

    #[test]
    fn the_feed_and_a_package_come_from_under_the_base_through_redirects() {
        let runtime = runtime();
        let package = vec![7u8; 300_000];
        let (base, asked) = serve(vec![
            ("200 OK", b"{\"Assets\":[]}".to_vec()),
            ("302 Found\r\nLocation: /moved", vec![]),
            ("200 OK", package.clone()),
        ]);
        let source = packages(&base, &runtime);
        assert_eq!(source.feed("win").unwrap(), b"{\"Assets\":[]}");
        let file = std::env::temp_dir().join(format!("panorama-source-{}", std::process::id()));
        let mut heard = vec![];
        source
            .save("P-1.0.0-full.nupkg", 300_000, &file, |p| heard.push(p))
            .unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), package);
        assert_eq!(heard.last(), Some(&100));
        assert!(heard.is_sorted());
        assert_eq!(
            asked.iter().take(3).collect::<Vec<_>>(),
            [
                "/latest/download/releases.win.json",
                "/latest/download/P-1.0.0-full.nupkg",
                "/moved"
            ]
        );
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn an_error_an_oversized_package_and_a_foreign_name_fail() {
        let runtime = runtime();
        let (base, _asked) = serve(vec![("404 Not Found", vec![]), ("200 OK", vec![0; 4096])]);
        let source = packages(&base, &runtime);
        assert!(source.feed("win").unwrap_err().contains("404"));
        let file = std::env::temp_dir().join(format!("panorama-over-{}", std::process::id()));
        assert!(source.save("a.nupkg", 1024, &file, |_| ()).is_err());
        let _ = std::fs::remove_file(&file);
        for name in ["", "..", "../a", "a/b", "a\\b"] {
            assert!(source.url(name).is_err(), "{name:?}");
        }
        assert!(
            source
                .url("https:evil?x#y")
                .unwrap()
                .as_str()
                .starts_with(&base)
        );
    }

    #[test]
    fn a_shipped_source_refuses_plain_http() {
        let runtime = runtime();
        let (base, asked) = serve(vec![("200 OK", b"{\"Assets\":[]}".to_vec())]);
        let source = Packages::new(&base, runtime.handle().clone()).unwrap();
        assert!(source.feed("win").is_err());
        assert!(asked.try_recv().is_err(), "nothing was asked for");
    }

    #[cfg(windows)]
    #[test]
    fn velopack_reads_the_feed_through_it() {
        use velopack::sources::UpdateSource;
        let runtime = runtime();
        let feed = br#"{"Assets":[{"PackageId":"PanoramaApp","Version":"9.0.0","Type":"Full","FileName":"a.nupkg","Size":3}]}"#;
        let (base, _asked) = serve(vec![("200 OK", feed.to_vec())]);
        let source = packages(&base, &runtime);
        let feed = source
            .get_release_feed("win", &velopack::bundle::Manifest::default(), "")
            .unwrap();
        assert_eq!(feed.Assets[0].Version, "9.0.0");
    }

    #[test]
    fn an_older_download_is_kept_only_while_offered_or_unconfirmable() {
        assert!(keep_pending("0.4.4", Feed::Unreachable));
        assert!(keep_pending("0.4.4", Feed::Answered(Some("0.4.4"))));
        assert!(!keep_pending("0.4.4", Feed::Answered(Some("0.4.10"))));
        assert!(!keep_pending("0.4.4", Feed::Answered(Some("0.4.3"))));
        assert!(!keep_pending("0.4.4", Feed::Answered(None)));
        assert!(!keep_pending("0.4.4-beta", Feed::Answered(Some("0.4.4"))));
    }

    #[test]
    fn a_size_past_any_package_is_refused_before_a_file_is_made() {
        let runtime = runtime();
        let source = packages("http://127.0.0.1:9/x", &runtime);
        let file = std::env::temp_dir().join(format!("panorama-huge-{}", std::process::id()));
        let error = source
            .save("a.nupkg", MAX_PACKAGE + 1, &file, |_| ())
            .unwrap_err();
        assert!(error.contains("larger than any package"), "{error}");
        assert!(!file.exists());
    }
}
