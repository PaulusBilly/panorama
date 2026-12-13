//! The invite service at `panorama.pbilly.dev`: it turns a room code into the host's endpoint
//! ticket. It never sees the party secret, a film or a stream. A party runs without it: full
//! invites keep working, and joined members never talk to it again.
use std::{fmt, time::Duration};

use serde::Deserialize;

use super::code::{RoomCode, SHORT_HOST};

const USER_AGENT: &str = concat!("Panorama/", env!("CARGO_PKG_VERSION"));
const TIMEOUT: Duration = Duration::from_secs(8);
/// Replies are a few hundred bytes.
const MAX_REPLY: usize = 4096;
/// Points the app at a local `wrangler dev` for testing.
const ENV_BASE: &str = "PANORAMA_INVITES_URL";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceError {
    /// Never issued.
    NotFound,
    /// Expired, or revoked by the host.
    Gone,
    RateLimited,
    /// The service answered with something else, or not at all.
    Unavailable,
    /// The request never reached it.
    Offline,
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "No party has this code",
            Self::Gone => "This code has expired",
            Self::RateLimited => "Too many tries",
            Self::Unavailable => "The invite service isn't answering",
            Self::Offline => "Couldn't reach the invite service",
        })
    }
}

impl std::error::Error for ServiceError {}

/// The host's hold on a code it created: only this revokes it.
#[derive(Clone, PartialEq, Eq)]
pub struct RevokeToken(String);

impl fmt::Debug for RevokeToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RevokeToken(..)")
    }
}

#[derive(Clone, Debug)]
pub struct Issued {
    pub code: RoomCode,
    pub revoke: RevokeToken,
    /// Unix seconds.
    pub expires_at: u64,
}

#[derive(Clone)]
pub struct InviteService {
    http: reqwest::Client,
    base: String,
}

impl fmt::Debug for InviteService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InviteService").finish_non_exhaustive()
    }
}

impl InviteService {
    /// The real service, or in a development build, the one `PANORAMA_INVITES_URL` names.
    pub fn new() -> Result<Self, ServiceError> {
        let base = std::env::var(ENV_BASE)
            .ok()
            .filter(|base| cfg!(debug_assertions) && !base.is_empty())
            .unwrap_or_else(|| format!("https://{SHORT_HOST}"));
        Self::at(&base)
    }

    /// HTTPS, or plain HTTP to this machine only, for `wrangler dev` and tests.
    pub fn at(base: &str) -> Result<Self, ServiceError> {
        let url = url::Url::parse(base).map_err(|_| ServiceError::Unavailable)?;
        let plain = url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        let local = matches!(
            url.host(),
            Some(url::Host::Domain("localhost"))
                | Some(url::Host::Ipv4(std::net::Ipv4Addr::LOCALHOST))
                | Some(url::Host::Ipv6(std::net::Ipv6Addr::LOCALHOST))
        );
        let local = match url.scheme() {
            "https" if plain => false,
            "http" if plain && local => true,
            _ => return Err(ServiceError::Unavailable),
        };
        let base = base.trim_end_matches('/').to_owned();
        let http = reqwest::Client::builder()
            .use_rustls_tls()
            .https_only(!local)
            .referer(false)
            .user_agent(USER_AGENT)
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ServiceError::Unavailable)?;
        Ok(Self { http, base })
    }

    /// A new code for the host at `ticket`.
    pub async fn create(&self, ticket: &str) -> Result<Issued, ServiceError> {
        #[derive(Deserialize)]
        struct Reply {
            code: String,
            revoke: String,
            expires_at: u64,
        }
        let reply = self
            .http
            .post(format!("{}/v1/invites", self.base))
            .json(&serde_json::json!({ "ticket": ticket }))
            .send()
            .await;
        let reply: Reply = read(reply, 201).await?;
        let code = RoomCode::parse(&reply.code)
            .filter(|code| code.as_str() == reply.code)
            .ok_or(ServiceError::Unavailable)?;
        let token_ok = (16..=128).contains(&reply.revoke.len())
            && reply
                .revoke
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !token_ok {
            return Err(ServiceError::Unavailable);
        }
        Ok(Issued {
            code,
            revoke: RevokeToken(reply.revoke),
            expires_at: reply.expires_at,
        })
    }

    /// The ticket of the host that holds `code`.
    pub async fn resolve(&self, code: RoomCode) -> Result<String, ServiceError> {
        #[derive(Deserialize)]
        struct Reply {
            ticket: String,
        }
        let reply = self
            .http
            .get(format!("{}/v1/invites/{}", self.base, code.as_str()))
            .send()
            .await;
        read::<Reply>(reply, 200).await.map(|reply| reply.ticket)
    }

    /// Nobody new finds the party by `code` after this. Those already in stay.
    pub async fn revoke(&self, code: RoomCode, token: &RevokeToken) -> Result<(), ServiceError> {
        let reply = self
            .http
            .delete(format!("{}/v1/invites/{}", self.base, code.as_str()))
            .bearer_auth(&token.0)
            .send()
            .await
            .map_err(|_| ServiceError::Offline)?;
        match reply.status().as_u16() {
            204 => Ok(()),
            status => Err(failure(status)),
        }
    }
}

async fn read<T: for<'de> Deserialize<'de>>(
    reply: reqwest::Result<reqwest::Response>,
    expect: u16,
) -> Result<T, ServiceError> {
    let mut reply = reply.map_err(|error| {
        if error.is_connect() || error.is_timeout() {
            ServiceError::Offline
        } else {
            ServiceError::Unavailable
        }
    })?;
    let status = reply.status().as_u16();
    if status != expect {
        return Err(failure(status));
    }
    let mut body = Vec::new();
    while let Some(chunk) = reply.chunk().await.map_err(|_| ServiceError::Unavailable)? {
        if body.len() + chunk.len() > MAX_REPLY {
            return Err(ServiceError::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| ServiceError::Unavailable)
}

fn failure(status: u16) -> ServiceError {
    match status {
        404 => ServiceError::NotFound,
        410 => ServiceError::Gone,
        429 => ServiceError::RateLimited,
        _ => ServiceError::Unavailable,
    }
}

#[cfg(test)]
#[path = "invites_tests.rs"]
mod tests;
