use std::time::Instant;

use super::*;

async fn pair(network: Network) -> (PartyEndpoint, PartyEndpoint, PartyConn, PartyConn) {
    let (host, _) = PartyEndpoint::bind_on(None, network)
        .await
        .expect("bind host");
    let (member, _) = PartyEndpoint::bind_on(None, network)
        .await
        .expect("bind member");
    let secret = PartySecret::generate().expect("secret");
    let invite = parse_invite(&host.invite(&secret).await.expect("invite")).expect("parse");
    assert_eq!(invite.secret, secret);

    let joining = async {
        let mut conn = member.connect(&invite).await.expect("connect");
        conn.send(r#"{"t":"hello"}"#).await.expect("first line");
        conn
    };
    let accepting = async {
        let joining = host.accept().await.expect("endpoint open");
        joining.handshake().await.expect("accept")
    };
    let (member_conn, host_conn) = tokio::join!(joining, accepting);
    (host, member, host_conn, member_conn)
}

#[tokio::test]
async fn loopback_exchanges_lines_both_ways() {
    let (host, member, mut at_host, mut at_member) = pair(Network::Loopback).await;

    assert_eq!(
        at_host.recv().await.unwrap().as_deref(),
        Some(r#"{"t":"hello"}"#)
    );
    assert_eq!(at_host.remote_id(), member.id());
    assert_eq!(at_member.remote_id(), host.id());

    at_host
        .send(r#"{"t":"welcome","member_id":1}"#)
        .await
        .unwrap();
    assert_eq!(
        at_member.recv().await.unwrap().as_deref(),
        Some(r#"{"t":"welcome","member_id":1}"#)
    );
    assert_eq!(at_member.path().map(|p| p.kind), Some(PathKind::Direct));
}

#[tokio::test]
async fn split_halves_read_and_write_together() {
    let (_host, _member, at_host, mut at_member) = pair(Network::Loopback).await;
    let (mut writer, mut reader) = at_host.split();
    assert!(reader.recv().await.unwrap().is_some());
    writer.send("one").await.unwrap();
    assert_eq!(at_member.recv().await.unwrap().as_deref(), Some("one"));
    at_member.send("two").await.unwrap();
    assert_eq!(reader.recv().await.unwrap().as_deref(), Some("two"));
    assert!(writer.path().is_some());
}

#[test]
fn an_internet_invite_names_only_the_relay() {
    let relay: iroh::RelayUrl = "https://euc1-1.relay.n0.iroh-canary.iroh.link./"
        .parse()
        .unwrap();
    let addr = EndpointAddr::new(SecretKey::generate().public())
        .with_relay_url(relay.clone())
        .with_ip_addr("192.168.1.20:51234".parse().unwrap())
        .with_ip_addr("[2001:db8::1]:51234".parse().unwrap())
        .with_ip_addr("203.0.113.9:40000".parse().unwrap());
    let secret = PartySecret::generate().unwrap();
    let invite = invite_for(addr.clone(), Network::Internet, &secret);
    assert!(invite.len() < 256, "{} chars", invite.len());
    let parsed = parse_invite(&invite).unwrap();
    assert_eq!(parsed.addr.id, addr.id);
    assert_eq!(parsed.addr.ip_addrs().count(), 0);
    assert_eq!(parsed.addr.relay_urls().collect::<Vec<_>>(), vec![&relay]);
    let local = invite_for(addr, Network::Loopback, &secret);
    assert_eq!(parse_invite(&local).unwrap().addr.ip_addrs().count(), 3);
}

#[tokio::test]
async fn bind_keeps_the_persisted_identity() {
    let (first, key) = PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .unwrap();
    let (second, same) = PartyEndpoint::bind_on(Some(key), Network::Loopback)
        .await
        .unwrap();
    assert_eq!(key, same);
    assert_eq!(first.id(), second.id());
}

#[tokio::test]
async fn recv_errors_on_line_over_64k() {
    let (_host, _member, mut at_host, mut at_member) = pair(Network::Loopback).await;
    assert!(at_host.recv().await.unwrap().is_some());

    at_member.send(&"a".repeat(MAX_LINE)).await.unwrap();
    assert_eq!(
        at_host.recv().await.unwrap().map(|l| l.len()),
        Some(MAX_LINE)
    );

    assert_eq!(
        at_member.send(&"a".repeat(MAX_LINE + 1)).await,
        Err(TransportError::InvalidLine)
    );
    let mut oversized = vec![b'a'; MAX_LINE + 1];
    oversized.push(b'\n');
    at_member.send.send.write_all(&oversized).await.unwrap();
    assert_eq!(at_host.recv().await, Err(TransportError::LineTooLong));
}

#[tokio::test]
async fn send_rejects_embedded_newline() {
    let (_host, _member, _at_host, mut at_member) = pair(Network::Loopback).await;
    assert_eq!(
        at_member.send("a\nb").await,
        Err(TransportError::InvalidLine)
    );
}

async fn sample_invite() -> String {
    let (host, _) = PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .unwrap();
    host.invite(&PartySecret::generate().unwrap())
        .await
        .unwrap()
}

fn parts(invite: &str) -> (String, String) {
    let fragment = invite
        .strip_prefix(WEB_INVITE)
        .and_then(|rest| rest.strip_prefix('#'))
        .expect("https invite");
    let (ticket, secret) = fragment.rsplit_once('.').expect("ticket.secret");
    (ticket.to_owned(), secret.to_owned())
}

#[tokio::test]
async fn https_invites_round_trip() {
    let invite = sample_invite().await;
    assert!(invite.starts_with("https://paulusbilly.github.io/panorama/join#"));
    let (ticket, secret) = parts(&invite);
    let parsed = parse_invite(&invite).unwrap();
    assert_eq!(parsed.secret.to_hex(), secret);
    for same in [
        invite.replacen('#', "/#", 1),
        format!("panorama://party/{ticket}.{secret}"),
        format!("panorama://party/{ticket}.{secret}/"),
        format!("{ticket}.{secret}"),
    ] {
        let again = parse_invite(&same).unwrap_or_else(|e| panic!("{same:?}: {e}"));
        assert_eq!(again.addr, parsed.addr);
        assert_eq!(again.secret, parsed.secret);
    }
}

#[tokio::test]
async fn old_panorama_links_still_parse() {
    let invite = sample_invite().await;
    let (ticket, secret) = parts(&invite);
    let old = parse_invite(&format!("panorama://party/{ticket}?s={secret}")).unwrap();
    let new = parse_invite(&invite).unwrap();
    assert_eq!(old.addr, new.addr);
    assert_eq!(old.secret, new.secret);
}

#[tokio::test]
async fn parse_invite_rejects_other_hosts_paths_and_schemes() {
    let invite = sample_invite().await;
    let (ticket, secret) = parts(&invite);
    let tail = format!("{ticket}.{secret}");
    for bad in [
        format!("https://evil.example/panorama/join#{tail}"),
        format!("https://paulusbilly.github.io.evil.example/panorama/join#{tail}"),
        format!("https://paulusbilly.github.io/panorama/other#{tail}"),
        format!("https://paulusbilly.github.io/panorama/join/x#{tail}"),
        format!("https://paulusbilly.github.io/panorama/joined#{tail}"),
        format!("https://paulusbilly.github.io/panorama/join?x=1#{tail}"),
        format!("https://user@paulusbilly.github.io/panorama/join#{tail}"),
        format!("http://paulusbilly.github.io/panorama/join#{tail}"),
        format!("https://paulusbilly.github.io/panorama/join{tail}"),
        "https://paulusbilly.github.io/panorama/join#".to_owned(),
        format!("https://party/{tail}"),
        format!("panorama://room/{tail}"),
        format!("PANORAMA://party/{tail}"),
        format!("panorama://party/{ticket}?s={secret}&x=1"),
        format!("{ticket}.{}", "a".repeat(MAX_INVITE)),
        tail.replace('.', "?s="),
        String::new(),
    ] {
        assert!(parse_invite(&bad).is_err(), "accepted {bad:?}");
    }
    assert_eq!(
        parse_invite(&format!("panorama://party/{ticket}")).unwrap_err(),
        InviteError::Shape
    );
    assert_eq!(
        parse_invite(&format!("panorama://party/endpointzzz.{secret}")).unwrap_err(),
        InviteError::Ticket
    );
    assert_eq!(
        parse_invite(&format!("{WEB_INVITE}#{ticket}.zz")).unwrap_err(),
        InviteError::Secret
    );
}

#[tokio::test]
async fn parse_invite_rejects_bad_secret() {
    let invite = sample_invite().await;
    let (ticket, _) = parts(&invite);
    let head = format!("panorama://party/{ticket}");
    for secret in [
        "",
        "abc",
        &"A".repeat(32),
        &"g".repeat(32),
        &"a".repeat(31),
        &"a".repeat(33),
    ] {
        assert_eq!(
            parse_invite(&format!("{head}?s={secret}")).unwrap_err(),
            InviteError::Secret,
            "accepted secret {secret:?}"
        );
    }
    assert_eq!(
        parse_invite(&format!("{head}?x={}", "a".repeat(32))).unwrap_err(),
        InviteError::Shape
    );
}

#[tokio::test]
async fn parse_invite_trims_whitespace() {
    let invite = sample_invite().await;
    let parsed = parse_invite(&format!("  \n{invite}\t \n")).unwrap();
    assert_eq!(parsed.secret, parse_invite(&invite).unwrap().secret);
}

#[test]
fn secret_round_trips_through_hex() {
    let secret = PartySecret::generate().unwrap();
    let hex = secret.to_hex();
    assert_eq!(hex.len(), 32);
    assert_eq!(PartySecret::from_hex(&hex), Some(secret.clone()));
    assert_ne!(PartySecret::generate().unwrap(), secret);
}

#[test]
fn secret_debug_is_redacted() {
    let hex = "ab".repeat(16);
    let secret = PartySecret::from_hex(&hex).unwrap();
    assert_eq!(format!("{secret:?}"), "PartySecret(..)");
    let invite = Invite {
        addr: EndpointAddr::new(SecretKey::generate().public()),
        secret,
    };
    let printed = format!("{invite:?}");
    assert!(printed.contains("PartySecret(..)") && !printed.contains(&hex));
}

#[tokio::test]
#[ignore = "needs the network"]
async fn relay_path_exchanges_a_line() {
    let started = Instant::now();
    let (_host, _member, mut at_host, mut at_member) = pair(Network::RelayOnly).await;
    assert_eq!(
        at_host.recv().await.unwrap().as_deref(),
        Some(r#"{"t":"hello"}"#)
    );
    at_host.send("pong").await.unwrap();
    assert_eq!(at_member.recv().await.unwrap().as_deref(), Some("pong"));
    let path = at_member.path().expect("a selected path");
    assert_eq!(path.kind, PathKind::Relayed);
    eprintln!(
        "relayed exchange in {:?}, rtt {:?}",
        started.elapsed(),
        path.rtt
    );
}

#[tokio::test]
async fn a_silent_peer_does_not_hold_up_the_next() {
    let (host, _) = PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .unwrap();
    let (silent, _) = PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .unwrap();
    let (member, _) = PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .unwrap();
    let secret = PartySecret::generate().unwrap();
    let invite = parse_invite(&host.invite(&secret).await.unwrap()).unwrap();
    let quiet = tokio::spawn({
        let invite = invite.clone();
        async move {
            let conn = silent.connect(&invite).await;
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop((silent, conn));
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let joining = async {
        let mut conn = member.connect(&invite).await.expect("connect");
        conn.send("hello").await.expect("first line");
        conn
    };
    let accepting = async {
        let mut handshakes = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                Some(joining) = host.accept() => {
                    handshakes.spawn(joining.handshake());
                }
                Some(Ok(Ok(conn))) = handshakes.join_next() => {
                    if conn.remote_id() == member.id() {
                        return conn;
                    }
                }
            }
        }
    };
    let (_member_conn, accepted) =
        tokio::join!(joining, timeout(Duration::from_secs(5), accepting));
    assert!(accepted.is_ok(), "the member waited on the silent peer");
    quiet.abort();
}

/// Carries packets between a guest and `target`, losing one in every `lose` each way and
/// holding the rest for `delay`. Returns the address to dial and the count lost.
async fn lossy(
    target: std::net::SocketAddr,
    lose: usize,
    delay: Duration,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::net::UdpSocket;
    let front = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let back = Arc::new(UdpSocket::bind("[::1]:0").await.unwrap());
    back.connect(target).await.unwrap();
    let address = front.local_addr().unwrap();
    let lost = Arc::new(AtomicUsize::new(0));
    let guest = Arc::new(Mutex::new(None));
    for up in [true, false] {
        let (front, back, guest, lost) = (front.clone(), back.clone(), guest.clone(), lost.clone());
        tokio::spawn(async move {
            let mut buffer = vec![0; 65536];
            let mut packet = 0_usize;
            loop {
                packet += 1;
                let length = if up {
                    let Ok((length, from)) = front.recv_from(&mut buffer).await else {
                        continue;
                    };
                    *guest.lock().unwrap() = Some(from);
                    length
                } else {
                    let Ok(length) = back.recv(&mut buffer).await else {
                        continue;
                    };
                    length
                };
                if packet.is_multiple_of(lose) {
                    lost.fetch_add(1, Ordering::SeqCst);
                    continue;
                }
                let bytes = buffer[..length].to_vec();
                let (front, back, guest) = (front.clone(), back.clone(), guest.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    let to = *guest.lock().unwrap();
                    let _ = match (up, to) {
                        (false, Some(to)) => front.send_to(&bytes, to).await,
                        _ => back.send(&bytes).await,
                    };
                });
            }
        });
    }
    (address, lost)
}

/// The host listens on IPv6 loopback only, so the guest has no way to it but the lossy one.
#[tokio::test]
async fn party_lines_arrive_once_and_in_order_over_loss_and_delay() {
    const LINES: usize = 200;
    let delay = Duration::from_millis(30);
    let host = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .clear_ip_transports()
        .bind_addr("[::1]:0")
        .unwrap()
        .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .unwrap();
    let (address, lost) = lossy(host.bound_sockets()[0], 10, delay).await;
    let invite = Invite {
        addr: EndpointAddr::new(host.id()).with_ip_addr(address),
        secret: PartySecret::generate().unwrap(),
    };
    let echo = tokio::spawn(async move {
        let conn = host.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        let mut buffer = [0; 4096];
        while let Ok(Some(length)) = recv.read(&mut buffer).await {
            if send.write_all(&buffer[..length]).await.is_err() {
                break;
            }
        }
    });
    let (guest, _) = PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .unwrap();
    let conn = guest.connect(&invite).await.expect("connect");
    let (mut sender, mut receiver) = conn.split();
    let sending = async {
        for index in 0..LINES {
            sender.send(&index.to_string()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let receiving = async {
        for index in 0..LINES {
            assert_eq!(
                receiver.recv().await.unwrap().as_deref(),
                Some(index.to_string().as_str())
            );
        }
    };
    timeout(Duration::from_secs(20), async {
        tokio::join!(sending, receiving)
    })
    .await
    .expect("the party stalled");
    let path = sender.path().expect("a selected path");
    assert_eq!(path.kind, PathKind::Direct);
    assert!(path.rtt >= 2 * delay, "{:?}", path.rtt);
    assert!(lost.load(std::sync::atomic::Ordering::SeqCst) >= 5);
    echo.abort();
}

#[test]
fn join_takes_a_full_invite_or_a_room_code() {
    let secret = PartySecret::generate().unwrap();
    let addr = EndpointAddr::new(SecretKey::generate().public());
    let link = invite_for(addr, Network::Loopback, &secret);
    assert!(matches!(parse_join(&link), Ok(Join::Invite(_))));
    for code in [
        "K7MP-4XQR",
        "https://panorama.pbilly.dev/K7MP4XQR",
        "panorama://join/k7mp4xqr",
    ] {
        assert!(matches!(parse_join(code), Ok(Join::Code(_))), "{code}");
    }
    assert_eq!(
        parse_join("https://example.com/K7MP4XQR").unwrap_err(),
        InviteError::Scheme
    );
    assert!(parse_join("hello").is_err());
    let a = parse_join("K7MP-4XQR").unwrap();
    assert!(a.same(&parse_join("panorama://join/K7MP4XQR").unwrap()));
    assert!(!a.same(&parse_join(&link).unwrap()));
}

#[test]
fn a_ticket_from_the_invite_service_is_checked() {
    let addr = EndpointAddr::new(SecretKey::generate().public());
    let ticket = ticket_for(addr.clone(), Network::Loopback).to_string();
    assert_eq!(parse_ticket(&ticket).unwrap().id, addr.id);
    for bad in ["", "NOT-LOWER", "abc", &"a".repeat(3000)] {
        assert_eq!(parse_ticket(bad).unwrap_err(), InviteError::Ticket);
    }
}

#[tokio::test]
async fn relays_are_checked_with_the_certificates_the_system_trusts() {
    use rustls::pki_types::{ServerName, UnixTime};
    #[allow(deprecated)]
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    assert!(crate::http::system_verifier(provider.clone()).is_ok());
    let verifier = relay_tls()
        .server_cert_verifier(provider)
        .expect("verifier");
    let unknown = rcgen::generate_simple_self_signed(vec!["relay.test".into()]).unwrap();
    let name = ServerName::try_from("relay.test").unwrap();
    let checked = verifier.verify_server_cert(unknown.cert.der(), &[], &name, &[], UnixTime::now());
    assert!(checked.is_err(), "nobody vouches for this certificate");
    PartyEndpoint::bind_on(None, Network::Loopback)
        .await
        .expect("an endpoint opens with these checks");
}
