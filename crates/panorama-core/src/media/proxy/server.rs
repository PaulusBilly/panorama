//! HTTP serving and peer validation.

use super::{
    Shared,
    session::{Mode, Session, cancelled},
};
use crate::{
    loopback::{self, authorized, empty, parse_client_range, token_in},
    media::{MediaError, fetch::FetchRequest, lock, range::header},
};
use futures::StreamExt;
use http::{Request, Response};
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::net::TcpListener;

type Body = loopback::Body<MediaError>;

pub(super) async fn accept(listener: TcpListener, shared: Arc<Shared>, deadline: Duration) {
    let listener = Arc::new(listener);
    accept_with(
        move || {
            let listener = listener.clone();
            async move { listener.accept().await }
        },
        shared,
        deadline,
    )
    .await;
}

async fn accept_with<F, Fut>(next: F, shared: Arc<Shared>, deadline: Duration)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<(tokio::net::TcpStream, SocketAddr)>>,
{
    let stop = shared.stop.clone();
    let stopped = || cancelled(stop.subscribe());
    loopback::accept(next, stopped, deadline, |socket, peer| {
        let shared = shared.clone();
        async move {
            let serve = |request| serve(request, peer, shared.clone());
            let stopping = cancelled(shared.stop.subscribe());
            loopback::serve_connection(socket, serve, stopping, deadline).await;
        }
    })
    .await;
}

#[cfg(test)]
mod tests;

/// A whole subtitle from memory. Players read these from start to end, so ranges are ignored.
fn subtitle(method: &http::Method, token: &str, shared: &Shared) -> Response<Body> {
    let bytes = lock(&shared.subtitles)
        .get(token)
        .map(|held| held.bytes.clone());
    let Some(bytes) = bytes else {
        return empty(404);
    };
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let content_type = if text.starts_with(b"WEBVTT") {
        "text/vtt"
    } else {
        "text/plain; charset=utf-8"
    };
    let mut response = empty(200);
    let headers = response.headers_mut();
    headers.insert("content-type", http::HeaderValue::from_static(content_type));
    headers.insert("content-length", bytes.len().into());
    headers.insert("cache-control", http::HeaderValue::from_static("no-store"));
    if method != http::Method::HEAD {
        *response.body_mut() = loopback::whole(bytes);
    }
    response
}

async fn serve(
    request: Request<Incoming>,
    peer: SocketAddr,
    shared: Arc<Shared>,
) -> Response<Body> {
    if !authorized(request.headers(), request.uri(), peer, &shared.host)
        || !loopback::reads(request.method())
    {
        return empty(404);
    }
    let path = request.uri().to_string();
    if let Some(token) = token_in(&path, "/subtitle/") {
        return subtitle(request.method(), token, &shared);
    }
    let token = token_in(&path, "/media/");
    let session = token.and_then(|token| lock(&shared.sessions).get(token).cloned());
    let Some(session) = session else {
        return empty(404);
    };
    if session.stopped() {
        return empty(if lock(&session.state).error.is_some() {
            502
        } else {
            404
        });
    }
    if lock(&session.state).readers.len() >= 8 {
        return empty(503);
    }
    let mode = match session.prepare().await {
        Ok(mode) => mode,
        Err(_) => return empty(502),
    };
    if mode == Mode::Passthrough {
        return passthrough(request, session).await;
    }
    let (size, content_type) = {
        let state = lock(&session.state);
        (state.size.unwrap_or(0), state.content_type.clone())
    };
    // An empty file has nothing for a player.
    let range = parse_client_range(header(request.headers(), "range"), size)
        .ok()
        .filter(|range| range.len() > 0);
    let Some(range) = range else {
        let mut response = empty(416);
        if let Ok(value) = http::HeaderValue::from_str(&format!("bytes */{size}")) {
            response.headers_mut().insert("content-range", value);
        }
        return response;
    };
    let mut response = empty(if range.ranged { 206 } else { 200 });
    for (name, value) in [
        ("accept-ranges", "bytes".into()),
        ("content-length", range.len().to_string()),
        ("content-type", content_type),
    ] {
        if let Ok(value) = http::HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    if range.ranged
        && let Ok(value) = http::HeaderValue::from_str(&range.content_range(size))
    {
        response.headers_mut().insert("content-range", value);
    }
    if request.method() == http::Method::HEAD {
        return response;
    }
    let reader = match session.add_reader(range.start) {
        Ok(reader) => reader,
        Err(_) => return empty(503),
    };
    let stream = futures::stream::unfold(Some(reader), move |reader| async move {
        let mut reader = reader?;
        match reader.read(range.end - 1).await {
            Ok(Some(bytes)) => Some((Ok::<_, MediaError>(Frame::data(bytes)), Some(reader))),
            Ok(None) => None,
            Err(error) => Some((Err(error), None)),
        }
    });
    *response.body_mut() = StreamBody::new(stream).boxed_unsync();
    response
}

async fn passthrough(request: Request<Incoming>, session: Arc<Session>) -> Response<Body> {
    let mut headers = http::HeaderMap::new();
    if let Some(range) = request.headers().get("range") {
        headers.insert("range", range.clone());
    }
    let source = lock(&session.state).source.clone();
    let upstream = tokio::select! {
        _ = cancelled(session.stop_signal.subscribe()) => return empty(410),
        result = session.fetch.fetch(source, FetchRequest { method: request.method().clone(), headers }) => match result { Ok(result) => result, Err(_) => return empty(502) },
    };
    let mut response = empty(upstream.status);
    for name in [
        "content-type",
        "content-length",
        "content-range",
        "accept-ranges",
    ] {
        if let Some(value) = upstream.headers.get(name) {
            response.headers_mut().insert(name, value.clone());
        }
    }
    if request.method() != http::Method::HEAD {
        let body = upstream
            .body
            .take_until(cancelled(session.stop_signal.subscribe()))
            .map(|part| part.map(Frame::data));
        *response.body_mut() = StreamBody::new(body).boxed_unsync();
    }
    response
}
