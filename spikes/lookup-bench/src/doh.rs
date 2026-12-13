//! A loopback DNS-over-HTTPS server that answers both formats from one script: the JSON API
//! the current resolver asks for and the RFC 8484 messages Hickory sends. It speaks HTTP/1.1
//! and HTTP/2 over TLS, and counts handshakes and questions per record type.
use std::{
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};

use bytes::Bytes;
use hickory_resolver::proto::{
    op::{Message, ResponseCode},
    rr::{Name, RData, Record, RecordType, rdata::SOA},
};
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, StatusCode, body::Incoming, service::service_fn};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use rcgen::{CertificateParams, KeyPair, SanType};
use tokio_rustls::{TlsAcceptor, rustls};

const TTL: u32 = 300;

#[derive(Clone, Copy, PartialEq)]
pub enum Answer {
    /// An address derived from the host name, see [`v4`] and [`v6`].
    Address,
    /// The name exists without this record type.
    NoData,
    NxDomain,
    /// What filtering resolvers return for a blocked name: 127.0.0.1 or ::1.
    Sinkhole,
}

#[derive(Clone, Copy)]
pub enum Reply {
    After(Duration, Answer),
    Hang,
    /// HTTP 500.
    Error,
    /// 200 with the right content type and an unreadable body.
    Garbage,
}

#[derive(Clone, Copy)]
pub struct Script {
    /// Slept after accepting, before the TLS handshake, to stand in for its round trips.
    pub handshake: Duration,
    pub a: Reply,
    pub aaaa: Reply,
}

#[derive(Default)]
pub struct Counts {
    pub a: AtomicUsize,
    pub aaaa: AtomicUsize,
    pub handshakes: AtomicUsize,
    /// Questions in the JSON format, to prove which path a client took.
    pub json: AtomicUsize,
}

/// Hickory puts the TLS name in the HTTP authority too, where a bare `::1` is invalid, so it
/// reaches the fixtures by this name, as it would reach `cloudflare-dns.com`. The current
/// resolver connects to the address, as it does to 1.1.1.1. Nothing looks the name up.
pub const SERVER: &str = "resolver.test";

/// A self-signed certificate for both loopback addresses and [`SERVER`].
pub struct Identity {
    pub certificate: Vec<u8>,
    key: Vec<u8>,
}

impl Identity {
    pub fn new() -> Self {
        let mut params = CertificateParams::default();
        params.subject_alt_names = vec![
            SanType::IpAddress(Ipv4Addr::LOCALHOST.into()),
            SanType::IpAddress(Ipv6Addr::LOCALHOST.into()),
            SanType::DnsName(SERVER.try_into().unwrap()),
        ];
        let key = KeyPair::generate().unwrap();
        Self {
            certificate: params.self_signed(&key).unwrap().der().to_vec(),
            key: key.serialize_der(),
        }
    }
}

impl Default for Identity {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Fixture {
    pub address: SocketAddr,
    pub counts: Arc<Counts>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    /// Hickory tracks servers by IP, so a second fixture needs the other loopback address.
    pub async fn start(ip: IpAddr, identity: &Identity, script: Script) -> Self {
        let listener = tokio::net::TcpListener::bind((ip, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut tls = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![identity.certificate.clone().into()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(identity.key.clone()).into(),
            )
            .unwrap();
        tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let tls = TlsAcceptor::from(Arc::new(tls));
        let counts = Arc::<Counts>::default();
        let shared = Arc::clone(&counts);
        let task = tokio::spawn(async move {
            // Dropped with the accept loop, which ends every connection too.
            let mut connections = tokio::task::JoinSet::new();
            while let Ok((socket, _)) = listener.accept().await {
                socket.set_nodelay(true).unwrap();
                let (tls, counts) = (tls.clone(), Arc::clone(&shared));
                connections.spawn(async move {
                    if !script.handshake.is_zero() {
                        tokio::time::sleep(script.handshake).await;
                    }
                    let Ok(socket) = tls.accept(socket).await else {
                        return;
                    };
                    counts.handshakes.fetch_add(1, SeqCst);
                    let service =
                        service_fn(|request| answer(request, script, Arc::clone(&counts)));
                    let _ = auto::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(socket), service)
                        .await;
                });
            }
        });
        Self {
            address,
            counts,
            task,
        }
    }

    pub fn questions(&self) -> usize {
        self.counts.a.load(SeqCst) + self.counts.aaaa.load(SeqCst)
    }
}

/// An address nothing listens on, so connections are refused at once.
pub async fn refused(ip: IpAddr) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind((ip, 0)).await.unwrap();
    listener.local_addr().unwrap()
}

/// `h123.test` is 123, so an answer for the wrong host is noticed.
fn index(host: &str) -> u8 {
    let digits: String = host.chars().filter(char::is_ascii_digit).collect();
    (digits.parse::<usize>().unwrap_or_default() % 250 + 1) as u8
}

pub fn v4(host: &str) -> IpAddr {
    Ipv4Addr::new(203, 0, 113, index(host)).into()
}

pub fn v6(host: &str) -> IpAddr {
    Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, index(host).into()).into()
}

async fn answer(
    request: Request<Incoming>,
    script: Script,
    counts: Arc<Counts>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let json = request.uri().query().map(|query| {
        let pairs: std::collections::HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        (pairs["name"].clone(), pairs["type"].clone())
    });
    let mut message = None;
    let (host, v6_asked) = match &json {
        Some((name, kind)) => {
            counts.json.fetch_add(1, SeqCst);
            assert_eq!(request.headers()["accept"], "application/dns-json");
            (name.clone(), kind == "AAAA")
        }
        None => {
            assert_eq!(request.headers()["content-type"], "application/dns-message");
            let Ok(body) = request.into_body().collect().await else {
                return Ok(Response::default());
            };
            let query = Message::from_vec(&body.to_bytes()).unwrap();
            let asked = query.queries[0].clone();
            assert!(matches!(
                asked.query_type(),
                RecordType::A | RecordType::AAAA
            ));
            message = Some(query);
            let host = asked.name().to_ascii();
            let host = host.trim_end_matches('.').to_owned();
            (host, asked.query_type() == RecordType::AAAA)
        }
    };
    let (counter, reply) = if v6_asked {
        (&counts.aaaa, script.aaaa)
    } else {
        (&counts.a, script.a)
    };
    counter.fetch_add(1, SeqCst);
    let body = match reply {
        Reply::Hang => std::future::pending().await,
        Reply::Error => {
            let mut response = Response::default();
            *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            return Ok(response);
        }
        Reply::Garbage => b"\xff\x00not an answer".to_vec(),
        Reply::After(delay, answer) => {
            // A zero-length sleep still waits for the next timer tick.
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            match message {
                Some(message) => wire(message, &host, v6_asked, answer),
                None => json_body(&host, v6_asked, answer),
            }
        }
    };
    let kind = match json {
        Some(_) => "application/dns-json",
        None => "application/dns-message",
    };
    Ok(Response::builder()
        .header("content-type", kind)
        .body(Full::new(body.into()))
        .unwrap())
}

fn address(host: &str, v6_asked: bool, answer: Answer) -> Option<IpAddr> {
    match (answer, v6_asked) {
        (Answer::Address, false) => Some(v4(host)),
        (Answer::Address, true) => Some(v6(host)),
        (Answer::Sinkhole, false) => Some(Ipv4Addr::LOCALHOST.into()),
        (Answer::Sinkhole, true) => Some(Ipv6Addr::LOCALHOST.into()),
        (Answer::NoData | Answer::NxDomain, _) => None,
    }
}

/// The fields Cloudflare's JSON API sends.
fn json_body(host: &str, v6_asked: bool, answer: Answer) -> Vec<u8> {
    let kind = if v6_asked { 28 } else { 1 };
    let status = if answer == Answer::NxDomain { 3 } else { 0 };
    let mut body = serde_json::json!({
        "Status": status, "TC": false, "RD": true, "RA": true, "AD": false, "CD": false,
        "Question": [{"name": host, "type": kind}],
    });
    match address(host, v6_asked, answer) {
        Some(ip) => {
            body["Answer"] = serde_json::json!([
                {"name": host, "type": kind, "TTL": TTL, "data": ip.to_string()}
            ]);
        }
        None => {
            body["Authority"] = serde_json::json!([
                {"name": "test", "type": 6, "TTL": TTL, "data": "ns.test. admin.test. 1 2 3 4 300"}
            ]);
        }
    }
    body.to_string().into_bytes()
}

fn wire(query: Message, host: &str, v6_asked: bool, answer: Answer) -> Vec<u8> {
    let mut response = query.into_response();
    response.metadata.recursion_available = true;
    match address(host, v6_asked, answer) {
        Some(ip) => {
            let name = Name::from_ascii(format!("{host}.")).unwrap();
            response.add_answer(Record::from_rdata(name, TTL, RData::from(ip)));
        }
        None => {
            if answer == Answer::NxDomain {
                response.metadata.response_code = ResponseCode::NXDomain;
            }
            let name = |text| Name::from_ascii(text).unwrap();
            let soa = SOA::new(name("ns.test."), name("admin.test."), 1, 2, 3, 4, TTL);
            response.add_authority(Record::from_rdata(name("test."), TTL, RData::SOA(soa)));
        }
    }
    response.to_vec().unwrap()
}
