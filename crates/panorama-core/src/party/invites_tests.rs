use std::sync::{Arc, Mutex};

use super::*;

/// One canned reply per request, in order. Records each request's method, path and
/// authorization header.
fn serve(replies: Vec<(u16, &'static str)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!(
        "http://127.0.0.1:{}",
        server.server_addr().to_ip().unwrap().port()
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for (status, body) in replies {
            let Ok(mut request) = server.recv() else {
                return;
            };
            let mut sent = String::new();
            let _ = request.as_reader().read_to_string(&mut sent);
            let auth = request
                .headers()
                .iter()
                .find(|h| h.field.equiv("Authorization"))
                .map(|h| h.value.to_string())
                .unwrap_or_default();
            log.lock().unwrap().push(format!(
                "{} {} {auth} {sent}",
                request.method(),
                request.url()
            ));
            let _ =
                request.respond(tiny_http::Response::from_string(body).with_status_code(status));
        }
    });
    (base, seen)
}

fn code() -> RoomCode {
    RoomCode::parse("K7MP4XQR").unwrap()
}

#[tokio::test]
async fn create_resolve_and_revoke_speak_the_services_api() {
    let (base, seen) = serve(vec![
        (
            201,
            r#"{"code":"K7MP4XQR","revoke":"abcdefghijklmnopqrstuvwxyz_-0123","expires_at":1700000000}"#,
        ),
        (200, r#"{"ticket":"endpointabc","expires_at":1700000000}"#),
        (204, ""),
    ]);
    let service = InviteService::at(&base).unwrap();
    let issued = service.create("endpointabc").await.unwrap();
    assert_eq!(issued.code, code());
    assert_eq!(issued.expires_at, 1_700_000_000);
    assert_eq!(service.resolve(code()).await.unwrap(), "endpointabc");
    service.revoke(code(), &issued.revoke).await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0], r#"POST /v1/invites  {"ticket":"endpointabc"}"#);
    assert_eq!(seen[1], "GET /v1/invites/K7MP4XQR  ");
    assert_eq!(
        seen[2],
        "DELETE /v1/invites/K7MP4XQR Bearer abcdefghijklmnopqrstuvwxyz_-0123 "
    );
}

#[tokio::test]
async fn each_refusal_says_why() {
    let (base, _) = serve(vec![
        (404, r#"{"error":"not_found"}"#),
        (410, r#"{"error":"gone"}"#),
        (429, r#"{"error":"rate_limited"}"#),
        (503, r#"{"error":"busy"}"#),
        (200, "not json"),
    ]);
    let service = InviteService::at(&base).unwrap();
    for expected in [
        ServiceError::NotFound,
        ServiceError::Gone,
        ServiceError::RateLimited,
        ServiceError::Unavailable,
        ServiceError::Unavailable,
    ] {
        assert_eq!(service.resolve(code()).await, Err(expected));
    }
}

#[tokio::test]
async fn a_service_that_hands_back_a_strange_code_is_not_trusted() {
    let (base, _) = serve(vec![
        (
            201,
            r#"{"code":"k7mp-4xqr","revoke":"abcdefghijklmnopqrstuvwxyz","expires_at":1}"#,
        ),
        (
            201,
            r#"{"code":"K7MP4XQR","revoke":"short","expires_at":1}"#,
        ),
    ]);
    let service = InviteService::at(&base).unwrap();
    assert_eq!(
        service.create("t").await.unwrap_err(),
        ServiceError::Unavailable
    );
    assert_eq!(
        service.create("t").await.unwrap_err(),
        ServiceError::Unavailable
    );
}

#[tokio::test]
async fn an_oversized_reply_is_dropped() {
    let huge: &'static str =
        Box::leak(format!(r#"{{"ticket":"{}"}}"#, "a".repeat(8000)).into_boxed_str());
    let (base, _) = serve(vec![(200, huge)]);
    let service = InviteService::at(&base).unwrap();
    assert_eq!(
        service.resolve(code()).await,
        Err(ServiceError::Unavailable)
    );
}

#[tokio::test]
async fn nothing_listening_is_offline() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let service = InviteService::at(&format!("http://127.0.0.1:{port}")).unwrap();
    assert_eq!(service.resolve(code()).await, Err(ServiceError::Offline));
}

#[test]
fn plain_http_is_for_this_machine_only() {
    assert!(InviteService::at("http://evil.example").is_err());
    assert!(InviteService::at("http://localhost:@evil.example").is_err());
    assert!(InviteService::at("http://127.0.0.1.evil.example:80").is_err());
    assert!(InviteService::at("https://user:pw@panorama.pbilly.dev").is_err());
    assert!(InviteService::at("http://[::1]:8787").is_ok());
    assert!(InviteService::at("ftp://127.0.0.1:1").is_err());
    assert!(InviteService::at("https://panorama.pbilly.dev").is_ok());
    assert!(InviteService::at("http://127.0.0.1:8787/").is_ok());
}

#[test]
fn the_revoke_token_never_prints() {
    assert_eq!(
        format!("{:?}", RevokeToken("secret".into())),
        "RevokeToken(..)"
    );
}
