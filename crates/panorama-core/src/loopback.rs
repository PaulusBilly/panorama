//! What the servers that hand a film to the player share: the media proxy and the torrent
//! server, both on 127.0.0.1 only.

use std::{
    convert::Infallible, future::Future, io, net::Ipv4Addr, net::SocketAddr, time::Duration,
};

use bytes::Bytes;
use http::{HeaderMap, Method, Request, Response, Uri, header};
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
};

use crate::media::range::MAX_SAFE_INTEGER;

pub(crate) type Body<E> = UnsyncBoxBody<Bytes, E>;

/// Listens on a free port of this computer. The second value is the only `Host` a request may
/// name.
pub(crate) async fn bind() -> io::Result<(TcpListener, String)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let host = listener.local_addr()?.to_string();
    Ok((listener, host))
}

/// Runs `connection` for each one `next` accepts until `stopped`, then gives those still open
/// `deadline` to finish. A failed accept is tried again shortly.
pub(crate) async fn accept<N, S, C>(
    mut next: impl FnMut() -> N,
    stopped: impl Fn() -> S,
    deadline: Duration,
    connection: impl Fn(TcpStream, SocketAddr) -> C,
) where
    N: Future<Output = io::Result<(TcpStream, SocketAddr)>>,
    S: Future<Output = ()>,
    C: Future<Output = ()> + Send + 'static,
{
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = stopped() => break,
            _ = connections.join_next(), if !connections.is_empty() => {},
            result = next() => match result {
                Ok((socket, peer)) => {
                    connections.spawn(connection(socket, peer));
                }
                Err(_) => tokio::select! {
                    biased;
                    _ = stopped() => break,
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {},
                },
            }
        }
    }
    // Closes the listener, so nothing new connects while the rest finish.
    drop(next);
    let drained = tokio::time::timeout(deadline, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    }
}

/// Answers one connection's requests with `serve` until it closes. Once `stopping`, the request
/// under way gets `deadline` to finish.
pub(crate) async fn serve_connection<E, R>(
    socket: TcpStream,
    serve: impl Fn(Request<Incoming>) -> R,
    stopping: impl Future<Output = ()>,
    deadline: Duration,
) where
    E: std::error::Error + Send + Sync + 'static,
    R: Future<Output = Response<Body<E>>>,
{
    let service = service_fn(|request| {
        let response = serve(request);
        async move { Ok::<_, Infallible>(response.await) }
    });
    let connection = http1::Builder::new().serve_connection(TokioIo::new(socket), service);
    tokio::pin!(connection);
    tokio::select! {
        biased;
        _ = &mut connection => {},
        _ = stopping => {
            connection.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(deadline, &mut connection).await;
        }
    }
}

/// Whether a request comes from this computer and names this server, once, as its host. A web
/// page whose own name was pointed here sends that name instead.
pub(crate) fn authorized(headers: &HeaderMap, uri: &Uri, peer: SocketAddr, host: &str) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    peer.ip().is_loopback()
        && hosts.next().is_some_and(|value| value == host)
        && hosts.next().is_none()
        && uri.scheme().is_none()
        && uri.authority().is_none()
}

/// Whether the server answers `method` at all.
pub(crate) fn reads(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
}

/// The token after `prefix`, when that is all there is: a query makes it another path.
pub(crate) fn token_in<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    path.strip_prefix(prefix).filter(|token| {
        token.len() == 32
            && token
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

pub(crate) fn empty<E: 'static>(status: u16) -> Response<Body<E>> {
    let mut response = Response::new(whole(Bytes::new()));
    if let Ok(status) = http::StatusCode::from_u16(status) {
        *response.status_mut() = status;
    }
    response
}

/// A body already in memory.
pub(crate) fn whole<E: 'static>(bytes: Bytes) -> Body<E> {
    Full::new(bytes)
        .map_err(|never: Infallible| match never {})
        .boxed_unsync()
}

/// The part of a file a player asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClientRange {
    /// First byte.
    pub start: u64,
    /// One past the last byte, so an empty file has a range too.
    pub end: u64,
    /// Whether to answer with this part (206) rather than the whole file (200).
    pub ranged: bool,
}

impl ClientRange {
    pub fn len(&self) -> u64 {
        self.end - self.start
    }

    /// The `Content-Range` of a part of a file of `size` bytes.
    pub fn content_range(&self, size: u64) -> String {
        format!("bytes {}-{}/{size}", self.start, self.end.saturating_sub(1))
    }
}

/// No byte of the file can be served for the range (416).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Unsatisfiable;

/// Reads a `Range` header for a file of `size` bytes. Anything but one valid byte range,
/// several ranges and one that runs backwards included, is ignored and means the whole file
/// (RFC 9110 14.2). Files past JavaScript's safe integers aren't served.
pub(crate) fn parse_client_range(
    value: Option<&str>,
    size: u64,
) -> Result<ClientRange, Unsatisfiable> {
    if size > MAX_SAFE_INTEGER {
        return Err(Unsatisfiable);
    }
    let whole = ClientRange {
        start: 0,
        end: size,
        ranged: false,
    };
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let Some((first, last)) = value
        .and_then(|value| value.strip_prefix("bytes="))
        .and_then(|value| value.split_once('-'))
        .filter(|(first, last)| digits(first) && digits(last))
    else {
        return Ok(whole);
    };
    let number = |text: &str| text.parse::<u64>().map_err(|_| Unsatisfiable);
    let (start, end) = match (first, last) {
        ("", "") => return Ok(whole),
        ("", suffix) => (size.saturating_sub(number(suffix)?), size),
        (first, "") => (number(first)?, size),
        (first, last) => {
            let (first, last) = (number(first)?, number(last)?);
            if last < first {
                return Ok(whole);
            }
            (first, last.saturating_add(1).min(size))
        }
    };
    if start >= size {
        return Err(Unsatisfiable);
    }
    Ok(ClientRange {
        start,
        end,
        ranged: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(value: &str, size: u64) -> Result<(u64, u64, bool), Unsatisfiable> {
        parse_client_range(Some(value), size).map(|range| (range.start, range.end, range.ranged))
    }

    #[test]
    fn one_byte_range_is_served_and_clipped_to_the_file() {
        for (value, expected) in [
            ("bytes=0-", (0, 10)),
            ("bytes=3-5", (3, 6)),
            ("bytes=9-9", (9, 10)),
            ("bytes=3-99", (3, 10)),
            ("bytes=3-18446744073709551615", (3, 10)),
            ("bytes=-4", (6, 10)),
            ("bytes=-99", (0, 10)),
        ] {
            assert_eq!(
                range(value, 10),
                Ok((expected.0, expected.1, true)),
                "{value}"
            );
        }
        let part = parse_client_range(Some("bytes=3-5"), 10).unwrap();
        assert_eq!(
            (part.len(), part.content_range(10).as_str()),
            (3, "bytes 3-5/10")
        );
    }

    #[test]
    fn a_header_that_is_not_one_valid_range_means_the_whole_file() {
        assert_eq!(parse_client_range(None, 10).unwrap().len(), 10);
        for value in [
            "bytes=5-3",
            "bytes=0-1,3-4",
            "bytes=0-1,",
            "bytes=-",
            "bytes=",
            "bytes=+1-3",
            "bytes= 1-3",
            "Bytes=1-3",
            "items=1-3",
            "1-3",
            "",
        ] {
            assert_eq!(range(value, 10), Ok((0, 10, false)), "{value:?}");
        }
    }

    #[test]
    fn a_range_without_a_byte_to_serve_is_unsatisfiable() {
        for value in [
            "bytes=10-",
            "bytes=10-12",
            "bytes=-0",
            "bytes=99999999999999999999-",
            "bytes=0-99999999999999999999",
        ] {
            assert_eq!(range(value, 10), Err(Unsatisfiable), "{value}");
        }
    }

    #[test]
    fn an_empty_file_has_a_whole_but_no_part() {
        assert_eq!(parse_client_range(None, 0).unwrap().len(), 0);
        for value in ["bytes=0-", "bytes=0-0", "bytes=-1", "bytes=-0"] {
            assert_eq!(range(value, 0), Err(Unsatisfiable), "{value}");
        }
    }

    #[test]
    fn a_file_past_the_safe_integers_is_not_served() {
        assert!(parse_client_range(None, MAX_SAFE_INTEGER).is_ok());
        assert_eq!(
            parse_client_range(None, MAX_SAFE_INTEGER + 1),
            Err(Unsatisfiable)
        );
        assert_eq!(range("bytes=0-1", u64::MAX), Err(Unsatisfiable));
    }

    #[test]
    fn a_token_is_the_whole_path_or_nothing() {
        let token = "0123456789abcdef0123456789abcdef";
        assert_eq!(token_in(&format!("/media/{token}"), "/media/"), Some(token));
        for path in [
            format!("/media/{token}?x=1"),
            format!("/media/{token}/"),
            format!("/torrent/{token}"),
            format!("/media/{}", token.to_uppercase()),
            "/media/".to_owned(),
        ] {
            assert_eq!(token_in(&path, "/media/"), None, "{path}");
        }
    }
}
