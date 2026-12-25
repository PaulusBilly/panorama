//! A guest finds a party by room code, knocks, is let in, and later rejoins with the full
//! invite the host handed over, over real loopback endpoints.
//!
//! The invite service is a stand-in unless `PANORAMA_TEST_INVITES_URL` points at a running one,
//! such as `wrangler dev` in `services/invites`.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use panorama_core::party::{
    ByeReason, ConnId, Down, HostInput, HostOutput, HostSession, HostSettings, MemberInput,
    MemberOutput, MemberSession, decode_down, decode_up, encode,
    invites::{InviteService, ServiceError},
    transport::{
        Join, Network, PartyConn, PartyEndpoint, PartySecret, invite_link, parse_join, parse_ticket,
    },
};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);

/// Create, resolve and revoke, in memory.
fn stand_in() -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!(
        "http://127.0.0.1:{}",
        server.server_addr().to_ip().unwrap().port()
    );
    let tickets = Arc::new(Mutex::new(HashMap::<String, Option<String>>::new()));
    std::thread::spawn(move || {
        for mut request in server.incoming_requests() {
            let url = request.url().to_owned();
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            let mut tickets = tickets.lock().unwrap();
            let (status, reply) = match (request.method().as_str(), url.as_str()) {
                ("POST", "/v1/invites") => {
                    let ticket =
                        serde_json::from_str::<serde_json::Value>(&body).unwrap()["ticket"]
                            .as_str()
                            .unwrap()
                            .to_owned();
                    tickets.insert("K7MP4XQR".into(), Some(ticket));
                    (
                        201,
                        r#"{"code":"K7MP4XQR","revoke":"abcdefghijklmnopqrstuvwxyz012345","expires_at":1}"#
                            .to_owned(),
                    )
                }
                ("GET", path) => match tickets.get(path.trim_start_matches("/v1/invites/")) {
                    Some(Some(ticket)) => (200, format!(r#"{{"ticket":"{ticket}"}}"#)),
                    Some(None) => (410, r#"{"error":"gone"}"#.to_owned()),
                    None => (404, r#"{"error":"not_found"}"#.to_owned()),
                },
                ("DELETE", path) => {
                    tickets.insert(path.trim_start_matches("/v1/invites/").into(), None);
                    (204, String::new())
                }
                _ => (405, String::new()),
            };
            let _ =
                request.respond(tiny_http::Response::from_string(reply).with_status_code(status));
        }
    });
    base
}

fn service() -> InviteService {
    let base = std::env::var("PANORAMA_TEST_INVITES_URL").unwrap_or_else(|_| stand_in());
    InviteService::at(&base).unwrap()
}

/// Feeds the host session one input and carries out what it says for `conn`.
async fn host_step(
    session: &mut HostSession,
    at_host: &mut PartyConn,
    conn: ConnId,
    now: i64,
    input: HostInput,
) {
    for output in session.handle(now, input) {
        if let HostOutput::Send { conn: to, msg } = output
            && to == conn
        {
            at_host.send(&encode(&msg)).await.unwrap();
        }
    }
}

/// Dials while the host accepts: the handshake needs both.
async fn meet(
    host: &PartyEndpoint,
    dial: impl std::future::Future<
        Output = Result<PartyConn, panorama_core::party::transport::TransportError>,
    >,
) -> (PartyConn, PartyConn) {
    let accept = async {
        timeout(WAIT, host.accept())
            .await
            .unwrap()
            .unwrap()
            .handshake()
            .await
    };
    let (at_guest, at_host) = tokio::join!(dial, accept);
    (at_guest.unwrap(), at_host.unwrap())
}

/// The next message the member hears, skipping pongs and roster updates.
async fn next_down(conn: &mut PartyConn) -> Down {
    loop {
        let line = timeout(WAIT, conn.recv()).await.unwrap().unwrap().unwrap();
        match decode_down(&line).unwrap() {
            Down::Pong { .. } | Down::Roster { .. } | Down::Notice(_) => {}
            msg => return msg,
        }
    }
}

#[tokio::test]
async fn a_guest_joins_by_code_and_rejoins_with_the_invite_it_was_handed() {
    let service = service();
    let (host_endpoint, _) = PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .unwrap();
    let secret = PartySecret::generate().unwrap();
    let full = host_endpoint.invite(&secret).await.unwrap();
    let issued = service.create(&host_endpoint.ticket()).await.unwrap();
    let mut host = HostSession::new("Alex".into(), secret.clone(), HostSettings::default());
    host.handle(0, HostInput::Code(Some(issued.code)));

    // The guest types the code.
    let Ok(Join::Code(code)) = parse_join(&issued.code.display().to_lowercase()) else {
        panic!("a code");
    };
    let ticket = service.resolve(code).await.unwrap();
    let (guest_endpoint, _) = PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .unwrap();
    let mut guest = MemberSession::with_code("Sam".into(), code);
    let knock = guest.handle(0, MemberInput::Start);
    let (mut at_guest, mut at_host) = meet(&host_endpoint, async {
        let mut conn = guest_endpoint.dial(parse_ticket(&ticket).unwrap()).await?;
        for output in &knock {
            if let MemberOutput::Send(up) = output {
                conn.send(&encode(up)).await?;
            }
        }
        Ok(conn)
    })
    .await;
    let conn = ConnId(1);
    let remote = at_host.remote_id().to_string();
    host_step(
        &mut host,
        &mut at_host,
        conn,
        10,
        HostInput::Connected { conn, remote },
    )
    .await;
    let knock = decode_up(&at_host.recv().await.unwrap().unwrap()).unwrap();
    host_step(
        &mut host,
        &mut at_host,
        conn,
        20,
        HostInput::Message { conn, msg: knock },
    )
    .await;

    // Waiting at the door: no welcome, no secret.
    let heard = next_down(&mut at_guest).await;
    assert_eq!(heard, Down::Knocked);
    assert_eq!(
        guest.handle(30, MemberInput::Down(heard)),
        vec![MemberOutput::Knocked]
    );

    host_step(&mut host, &mut at_host, conn, 40, HostInput::Admit { conn }).await;
    let welcome = next_down(&mut at_guest).await;
    assert!(matches!(welcome, Down::Welcome { .. }));
    guest.handle(50, MemberInput::Down(welcome));
    let pass = next_down(&mut at_guest).await;
    let handed = guest
        .handle(60, MemberInput::Down(pass))
        .into_iter()
        .find_map(|output| match output {
            MemberOutput::Pass(secret) => Some(secret),
            _ => None,
        })
        .expect("the secret, once let in");
    let rejoin = invite_link(&ticket, &handed);
    let Ok(Join::Invite(rejoin)) = parse_join(&rejoin) else {
        panic!("a full invite");
    };
    assert!(rejoin.secret == secret);
    assert!(matches!(parse_join(&full), Ok(Join::Invite(full)) if full.addr.id == rejoin.addr.id));

    // The host retires the code: new knocks fail at the service and at the host.
    service.revoke(issued.code, &issued.revoke).await.unwrap();
    host.handle(70, HostInput::Code(None));
    assert_eq!(service.resolve(code).await, Err(ServiceError::Gone));

    // The connection drops; the guest comes back with the full invite, straight in.
    drop(at_guest);
    let mut back = MemberSession::new("Sam".into(), rejoin.secret.clone());
    let hello = back.handle(100, MemberInput::Start);
    let (mut again, mut at_host) = meet(&host_endpoint, async {
        let mut conn = guest_endpoint.connect(&rejoin).await?;
        for output in &hello {
            if let MemberOutput::Send(up) = output {
                conn.send(&encode(up)).await?;
            }
        }
        Ok(conn)
    })
    .await;
    let conn = ConnId(2);
    let remote = at_host.remote_id().to_string();
    host_step(
        &mut host,
        &mut at_host,
        conn,
        110,
        HostInput::Connected { conn, remote },
    )
    .await;
    let hello = decode_up(&at_host.recv().await.unwrap().unwrap()).unwrap();
    host_step(
        &mut host,
        &mut at_host,
        conn,
        120,
        HostInput::Message { conn, msg: hello },
    )
    .await;
    assert!(matches!(next_down(&mut again).await, Down::Welcome { .. }));

    // A stranger with the old code is turned away by the host itself.
    let (stranger_endpoint, _) = PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .unwrap();
    let mut late = MemberSession::with_code("Kim".into(), code);
    let knock = late.handle(0, MemberInput::Start);
    let (mut stranger, mut at_host) = meet(&host_endpoint, async {
        let mut conn = stranger_endpoint
            .dial(parse_ticket(&ticket).unwrap())
            .await?;
        for output in &knock {
            if let MemberOutput::Send(up) = output {
                conn.send(&encode(up)).await?;
            }
        }
        Ok(conn)
    })
    .await;
    let conn = ConnId(3);
    let remote = at_host.remote_id().to_string();
    host_step(
        &mut host,
        &mut at_host,
        conn,
        130,
        HostInput::Connected { conn, remote },
    )
    .await;
    let knock = decode_up(&at_host.recv().await.unwrap().unwrap()).unwrap();
    host_step(
        &mut host,
        &mut at_host,
        conn,
        140,
        HostInput::Message { conn, msg: knock },
    )
    .await;
    assert_eq!(
        next_down(&mut stranger).await,
        Down::Bye {
            reason: ByeReason::BadCode
        }
    );
}
