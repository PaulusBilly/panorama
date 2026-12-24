use super::{
    TorrentError, lock,
    runtime::Shared,
    stream::{Playback, Reader},
};
use crate::loopback::{self, Unsatisfiable, authorized, empty, parse_client_range, token_in};
use bytes::Bytes;
use http::{Method, Request, Response, header};
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use std::{io::SeekFrom, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    net::TcpListener,
    sync::watch,
};
use tokio_util::sync::CancellationToken;

type Body = loopback::Body<TorrentError>;
/// The playback a connection last asked for, whose end closes it.
type Lease = Option<CancellationToken>;
const DEADLINE: Duration = Duration::from_millis(300);

pub(super) async fn accept(listener: TcpListener, shared: Arc<Shared>) {
    let listener = Arc::new(listener);
    let next = move || {
        let listener = listener.clone();
        async move { listener.accept().await }
    };
    let stopped = || shared.stop.cancelled();
    loopback::accept(next, stopped, DEADLINE, |socket, peer| {
        let shared = shared.clone();
        async move {
            let (lease, leases) = watch::channel(None);
            let serve = |request| serve(request, peer, shared.clone(), lease.clone());
            let stopping = stopping(&shared.stop, leases);
            loopback::serve_connection(socket, serve, stopping, DEADLINE).await;
        }
    })
    .await;
}

/// Ends when the server stops or the playback being served does.
async fn stopping(stop: &CancellationToken, mut leases: watch::Receiver<Lease>) {
    loop {
        let lease = leases.borrow_and_update().clone().unwrap_or_default();
        tokio::select! {
            biased;
            _ = stop.cancelled() => return,
            _ = lease.cancelled() => return,
            Ok(()) = leases.changed() => {}
        }
    }
}

async fn serve(
    request: Request<Incoming>,
    peer: SocketAddr,
    shared: Arc<Shared>,
    lease: watch::Sender<Lease>,
) -> Response<Body> {
    if !authorized(request.headers(), request.uri(), peer, &shared.host)
        || !loopback::reads(request.method())
    {
        return empty(404);
    }
    let path = request.uri().to_string();
    let playback =
        token_in(&path, "/torrent/").and_then(|token| lock(&shared.routes).get(token).cloned());
    let Some(playback) = playback else {
        return empty(404);
    };
    lease.send_replace(Some(playback.stop.clone()));
    if playback.stop.is_cancelled() {
        return empty(410);
    }
    if playback.entry.snapshot().error.is_some() {
        return empty(503);
    }
    let range = if request.method() == Method::HEAD
        || request.headers().contains_key(header::IF_RANGE)
        || request.headers().get_all(header::RANGE).iter().count() > 1
    {
        None
    } else {
        request
            .headers()
            .get(header::RANGE)
            .and_then(|value| value.to_str().ok())
    };
    let range = match parse_client_range(range, playback.size) {
        Ok(range) => range,
        Err(Unsatisfiable) => {
            let mut response = empty(416);
            insert(
                &mut response,
                header::CONTENT_RANGE,
                format!("bytes */{}", playback.size),
            );
            insert(&mut response, header::CONTENT_LENGTH, "0".into());
            return response;
        }
    };
    let length = range.len();
    let mut response = empty(if range.ranged { 206 } else { 200 });
    insert(&mut response, header::ACCEPT_RANGES, "bytes".into());
    insert(
        &mut response,
        header::CONTENT_TYPE,
        "application/octet-stream".into(),
    );
    insert(&mut response, header::CONTENT_LENGTH, length.to_string());
    if range.ranged {
        insert(
            &mut response,
            header::CONTENT_RANGE,
            range.content_range(playback.size),
        );
    }
    if request.method() == Method::HEAD || length == 0 {
        return response;
    }
    let reader = tokio::select! {
        _ = playback.stop.cancelled() => return empty(410),
        result = tokio::time::timeout(shared.options.no_peers_timeout, playback.entry.reader(playback.index)) => result,
    };
    let mut reader = match reader {
        Ok(Ok(reader)) => reader,
        _ => return empty(503),
    };
    if reader
        .inner
        .seek(SeekFrom::Start(range.start))
        .await
        .is_err()
    {
        return empty(503);
    }
    lock(&playback.entry.activity).last_progress = tokio::time::Instant::now();
    *response.body_mut() = body(reader, length, playback);
    response
}

pub(super) fn body(reader: Reader, length: u64, playback: Arc<Playback>) -> Body {
    let stream = futures::stream::try_unfold(
        (reader, length, playback),
        |(mut reader, remaining, playback)| async move {
            if remaining == 0 {
                return Ok(None);
            }
            if let Some(error) = playback.entry.snapshot().error {
                return Err(error);
            }
            let mut buf = vec![0; remaining.min(64 * 1024) as usize];
            let count = {
                let read = reader.inner.read(&mut buf);
                tokio::pin!(read);
                let mut interval = tokio::time::interval(Duration::from_millis(50));
                loop {
                    tokio::select! {
                        _ = playback.stop.cancelled() => return Err(TorrentError::Cancelled),
                        _ = interval.tick() => {
                            if let Some(error) = playback.entry.snapshot().error {
                                return Err(error);
                            }
                        }
                        result = &mut read => break result.map_err(|_| {
                            let error = playback.entry.snapshot().error.unwrap_or(TorrentError::Engine);
                            playback.entry.fail(error);
                            error
                        })?,
                    }
                }
            };
            if count == 0 {
                return Err(TorrentError::Engine);
            }
            buf.truncate(count);
            Ok(Some((
                Frame::data(Bytes::from(buf)),
                (reader, remaining - count as u64, playback),
            )))
        },
    );
    StreamBody::new(stream).boxed_unsync()
}

fn insert(response: &mut Response<Body>, name: header::HeaderName, value: String) {
    if let Ok(value) = value.parse() {
        response.headers_mut().insert(name, value);
    }
}
