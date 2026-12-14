//! A small TorBox client: turns a torrent's info hash into a playable HTTPS link, for torrents
//! TorBox already has cached. It never starts an uncached download.
//!
//! The API key travels in a header (a query parameter for `requestdl`, which the API requires).
//! No error, `Debug` output or log line carries it or a request URL: every failure is reduced
//! to a [`TorBoxError`] without formatting the underlying error.

use std::{fmt, time::Duration};

use reqwest::{Method, StatusCode};
use serde_json::Value;
use url::Url;

const BASE: &str = "https://api.torbox.app";
const CONNECT: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(15);
const BODY_LIMIT: usize = 2 * 1024 * 1024;
const BOUNDARY: &str = "----PanoramaTorBox7f3a9c1e5b2d4086";
const READY_ATTEMPTS: usize = 3;
const READY_WAIT: Duration = Duration::from_secs(1);
const VIDEO_EXTENSIONS: [&str; 7] = ["mkv", "mp4", "avi", "m4v", "webm", "ts", "mov"];

/// A TorBox API key. `Debug` never shows it.
#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    /// 8 to 128 characters of letters, digits, `-` and `_`.
    pub fn new(key: &str) -> Result<Self, TorBoxError> {
        let key = key.trim();
        let valid = (8..=128).contains(&key.len())
            && key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if valid {
            Ok(Self(key.to_owned()))
        } else {
            Err(TorBoxError::BadKey)
        }
    }

    /// The key itself, only for keeping it in the app's store.
    pub fn secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(..)")
    }
}

/// What the host's addon said about the file being played. TorBox file ids belong to each
/// account's own record, so `index` is carried but never used as an id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileHint {
    pub index: Option<u16>,
    pub name: Option<String>,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedFile {
    pub torrent_id: u64,
    pub file_id: u64,
    pub file_name: String,
    pub size: u64,
    pub url: Url,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TorBoxError {
    NotCached,
    BadKey,
    RateLimited,
    NoVideo,
    Network,
    Invalid,
}

impl fmt::Display for TorBoxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotCached => "the torrent isn't cached on TorBox",
            Self::BadKey => "TorBox rejected the API key",
            Self::RateLimited => "TorBox is rate limiting requests",
            Self::NoVideo => "the torrent has no video file",
            Self::Network => "TorBox couldn't be reached",
            Self::Invalid => "TorBox sent an unexpected answer",
        })
    }
}

impl std::error::Error for TorBoxError {}

pub struct TorBox {
    client: reqwest::Client,
    base: Url,
    key: ApiKey,
}

impl fmt::Debug for TorBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TorBox(..)")
    }
}

struct Reply {
    status: StatusCode,
    body: Value,
}

impl TorBox {
    pub fn new(key: ApiKey) -> Result<Self, TorBoxError> {
        Self::build(key, Url::parse(BASE).map_err(|_| TorBoxError::Invalid)?)
    }

    /// Points at a local fake server; plain HTTP is accepted only here.
    #[cfg(test)]
    pub(crate) fn with_base(key: ApiKey, base: Url) -> Result<Self, TorBoxError> {
        Self::build(key, base)
    }

    fn build(key: ApiKey, base: Url) -> Result<Self, TorBoxError> {
        let client = crate::http::builder()
            .user_agent(crate::http::USER_AGENT)
            .connect_timeout(CONNECT)
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| TorBoxError::Network)?;
        Ok(Self { client, base, key })
    }

    pub async fn check_key(&self) -> Result<(), TorBoxError> {
        let reply = self.call(Method::GET, "user/me", &[], None).await?;
        self.data(reply).map(|_| ())
    }

    pub async fn cached_file(
        &self,
        info_hash: &str,
        hint: &FileHint,
    ) -> Result<CachedFile, TorBoxError> {
        let hash = info_hash.to_ascii_lowercase();
        if hash.len() != 40 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(TorBoxError::Invalid);
        }
        if !self.is_cached(&hash).await? {
            return Err(TorBoxError::NotCached);
        }
        let torrent_id = self.add_cached(&hash).await?;
        let files = self.files(torrent_id).await?;
        let file = choose(&files, hint).ok_or(TorBoxError::NoVideo)?;
        let url = self.refresh(torrent_id, file.id).await?;
        Ok(CachedFile {
            torrent_id,
            file_id: file.id,
            file_name: file.label.clone(),
            size: file.size,
            url,
        })
    }

    /// A link that stays good until the key is reset or the torrent deleted: each open answers
    /// with a fresh download link. It carries the key, so it must never be logged.
    pub fn permalink(&self, torrent_id: u64, file_id: u64) -> Result<Url, TorBoxError> {
        let mut url = self
            .base
            .join("v1/api/torrents/requestdl")
            .map_err(|_| TorBoxError::Invalid)?;
        url.query_pairs_mut()
            .append_pair("token", &self.key.0)
            .append_pair("torrent_id", &torrent_id.to_string())
            .append_pair("file_id", &file_id.to_string())
            .append_pair("redirect", "true");
        Ok(url)
    }

    /// A fresh download link for a file already found, for when the earlier one has expired.
    pub async fn refresh(&self, torrent_id: u64, file_id: u64) -> Result<Url, TorBoxError> {
        let query = [
            ("token", self.key.0.clone()),
            ("torrent_id", torrent_id.to_string()),
            ("file_id", file_id.to_string()),
        ];
        let reply = self
            .call(Method::GET, "torrents/requestdl", &query, None)
            .await?;
        let data = self.data(reply)?;
        let url = data
            .as_str()
            .and_then(|text| Url::parse(text).ok())
            .ok_or(TorBoxError::Invalid)?;
        if url.scheme() == "https" && url.host_str().is_some() {
            Ok(url)
        } else {
            Err(TorBoxError::Invalid)
        }
    }

    async fn is_cached(&self, hash: &str) -> Result<bool, TorBoxError> {
        let query = [
            ("hash", hash.to_owned()),
            ("format", "object".to_owned()),
            ("list_files", "true".to_owned()),
        ];
        let reply = self
            .call(Method::GET, "torrents/checkcached", &query, None)
            .await?;
        let data = self.data(reply)?;
        Ok(data.as_object().is_some_and(|map| {
            map.iter()
                .any(|(key, value)| key.eq_ignore_ascii_case(hash) && value.is_object())
        }))
    }

    /// Adds the torrent to the account only if TorBox has it cached, and returns its id there.
    async fn add_cached(&self, hash: &str) -> Result<u64, TorBoxError> {
        let body = form(&[
            ("magnet", &format!("magnet:?xt=urn:btih:{hash}")),
            ("add_only_if_cached", "true"),
            ("seed", "1"),
            ("allow_zip", "false"),
        ]);
        let reply = self
            .call(Method::POST, "torrents/createtorrent", &[], Some(body))
            .await?;
        let status = reply.status;
        let success = reply.body.get("success").and_then(Value::as_bool) == Some(true);
        if status.is_success() && success {
            let id = reply
                .body
                .get("data")
                .and_then(|data| data.get("torrent_id"))
                .and_then(as_id);
            return id.ok_or(TorBoxError::Invalid);
        }
        let error = text(&reply.body, "error").to_ascii_uppercase();
        let detail = text(&reply.body, "detail").to_ascii_lowercase();
        let duplicate = ["DUPLICATE", "ACTIVE_LIMIT", "ALREADY"]
            .iter()
            .any(|word| error.contains(word))
            || detail.contains("already");
        if duplicate {
            return self.find_in_list(hash).await?.ok_or(TorBoxError::NotCached);
        }
        if error.contains("CACHED") || detail.contains("cached") || error.contains("NOT_ADDED") {
            return Err(TorBoxError::NotCached);
        }
        match self.data(reply) {
            Err(error) => Err(error),
            Ok(_) => Err(TorBoxError::Invalid),
        }
    }

    async fn find_in_list(&self, hash: &str) -> Result<Option<u64>, TorBoxError> {
        let query = [("bypass_cache", "true".to_owned())];
        let reply = self
            .call(Method::GET, "torrents/mylist", &query, None)
            .await?;
        let data = self.data(reply)?;
        Ok(data.as_array().and_then(|items| {
            items.iter().find_map(|item| {
                let same = item
                    .get("hash")
                    .and_then(Value::as_str)
                    .is_some_and(|found| found.eq_ignore_ascii_case(hash));
                same.then(|| item.get("id").and_then(as_id)).flatten()
            })
        }))
    }

    /// The torrent's files, waiting a little while TorBox is still listing them.
    async fn files(&self, torrent_id: u64) -> Result<Vec<File>, TorBoxError> {
        for attempt in 0..READY_ATTEMPTS {
            let query = [
                ("id", torrent_id.to_string()),
                ("bypass_cache", "true".to_owned()),
            ];
            let reply = self
                .call(Method::GET, "torrents/mylist", &query, None)
                .await?;
            let data = self.data(reply)?;
            let item = match &data {
                Value::Array(items) => items
                    .iter()
                    .find(|item| item.get("id").and_then(as_id) == Some(torrent_id)),
                other => Some(other),
            };
            let files: Vec<File> = item
                .and_then(|item| item.get("files"))
                .and_then(Value::as_array)
                .map(|files| files.iter().filter_map(File::parse).collect())
                .unwrap_or_default();
            if !files.is_empty() {
                return Ok(files);
            }
            if attempt + 1 < READY_ATTEMPTS {
                tokio::time::sleep(READY_WAIT).await;
            }
        }
        Err(TorBoxError::NoVideo)
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Vec<u8>>,
    ) -> Result<Reply, TorBoxError> {
        let mut url = self
            .base
            .join(&format!("v1/api/{path}"))
            .map_err(|_| TorBoxError::Invalid)?;
        if !query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(query.iter().map(|(k, v)| (*k, v.as_str())));
        }
        let mut request = self
            .client
            .request(method, url)
            .bearer_auth(&self.key.0)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = body {
            request = request
                .header(
                    reqwest::header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(body);
        }
        let mut response = request.send().await.map_err(|_| TorBoxError::Network)?;
        let status = response.status();
        if response
            .content_length()
            .is_some_and(|length| length > BODY_LIMIT as u64)
        {
            return Err(TorBoxError::Invalid);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| TorBoxError::Network)? {
            if chunk.len() > BODY_LIMIT - bytes.len() {
                return Err(TorBoxError::Invalid);
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(Reply { status, body })
    }

    /// The `data` of a successful reply, or the error the status and envelope describe.
    fn data(&self, reply: Reply) -> Result<Value, TorBoxError> {
        let Reply { status, mut body } = reply;
        let error = text(&body, "error").to_ascii_uppercase();
        if status == StatusCode::TOO_MANY_REQUESTS || error.contains("RATE_LIMIT") {
            return Err(TorBoxError::RateLimited);
        }
        if status == StatusCode::UNAUTHORIZED
            || status == StatusCode::FORBIDDEN
            || ["AUTH_ERROR", "BAD_TOKEN", "NO_AUTH"]
                .iter()
                .any(|code| error.contains(code))
        {
            return Err(TorBoxError::BadKey);
        }
        if status.is_server_error() {
            return Err(TorBoxError::Network);
        }
        let success = body.get("success").and_then(Value::as_bool) == Some(true);
        if !status.is_success() || !success {
            return Err(TorBoxError::Invalid);
        }
        Ok(body.get_mut("data").map_or(Value::Null, Value::take))
    }
}

struct File {
    id: u64,
    /// The short name, or the last segment of the full name.
    label: String,
    full: String,
    size: u64,
    video: bool,
}

impl File {
    fn parse(value: &Value) -> Option<Self> {
        let id = value.get("id").and_then(as_id)?;
        let full = value
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let short = value
            .get("short_name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        let label = short
            .map(str::to_owned)
            .unwrap_or_else(|| last_segment(full).to_owned());
        let mime = value
            .get("mimetype")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let extension = label
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase());
        let video = mime.starts_with("video/")
            || extension.is_some_and(|ext| VIDEO_EXTENSIONS.contains(&ext.as_str()));
        Some(Self {
            id,
            label,
            full: full.to_owned(),
            size: value.get("size").and_then(Value::as_u64).unwrap_or(0),
            video,
        })
    }

    fn named(&self, name: &str) -> bool {
        self.label.eq_ignore_ascii_case(name) || last_segment(&self.full).eq_ignore_ascii_case(name)
    }
}

fn choose<'a>(files: &'a [File], hint: &FileHint) -> Option<&'a File> {
    let name = hint
        .name
        .as_deref()
        .map(last_segment)
        .filter(|n| !n.is_empty());
    if let Some(name) = name
        && let Some(file) = files.iter().find(|file| file.named(name))
    {
        return Some(file);
    }
    if let Some(size) = hint.size
        && let Some(file) = files.iter().find(|file| file.size == size)
    {
        return Some(file);
    }
    let mut videos = files.iter().filter(|file| file.video);
    let first = videos.next()?;
    if videos.clone().next().is_none() {
        return Some(first);
    }
    // In a pack, a named file that isn't here is another episode's: guessing plays the
    // wrong one. Only with nothing to go by is the largest video the film.
    if name.is_some() || hint.size.is_some() {
        return None;
    }
    files
        .iter()
        .filter(|file| file.video)
        .max_by_key(|file| file.size)
}

fn last_segment(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

fn as_id(value: &Value) -> Option<u64> {
    value.as_u64()
}

fn text<'a>(body: &'a Value, field: &str) -> &'a str {
    body.get(field).and_then(Value::as_str).unwrap_or_default()
}

/// A `multipart/form-data` body of plain text fields.
fn form(fields: &[(&str, &str)]) -> Vec<u8> {
    let mut body = String::new();
    for (name, value) in fields {
        body.push_str(&format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        ));
    }
    body.push_str(&format!("--{BOUNDARY}--\r\n"));
    body.into_bytes()
}

#[cfg(test)]
mod tests;
