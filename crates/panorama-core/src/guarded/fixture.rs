//! An HTTP proxy and an HTTPS server on this computer that record what they are asked for.

use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        self,
        pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};

use super::SystemProxy;

/// The names an [`Origin`]'s certificate is for.
const NAMES: [&str; 4] = [
    "media.example",
    "cdn.example",
    "other.example",
    crate::party::code::SHORT_HOST,
];

type Heads = Arc<Mutex<Vec<String>>>;

/// A request's head in lower case, or `None` if the connection ends first.
async fn head(socket: &mut (impl AsyncRead + Unpin)) -> Option<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(socket.read_u8().await.ok()?);
    }
    Some(String::from_utf8(head).unwrap().to_ascii_lowercase())
}

pub(crate) struct Proxy {
    address: SocketAddr,
    /// Every request's head, in order.
    pub(crate) asked: Heads,
    task: JoinHandle<()>,
}

impl Proxy {
    /// Tunnels every CONNECT to `upstream`, and answers any plain request itself as if it had
    /// reached something.
    pub(crate) async fn start(upstream: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let asked = Heads::default();
        let heads = Arc::clone(&asked);
        let task = tokio::spawn(async move {
            loop {
                let (mut client, _) = listener.accept().await.unwrap();
                let heads = Arc::clone(&heads);
                tokio::spawn(async move {
                    let Some(head) = head(&mut client).await else {
                        return;
                    };
                    let tunnel = head.starts_with("connect ");
                    heads.lock().unwrap().push(head);
                    if tunnel {
                        let mut server = TcpStream::connect(upstream).await.unwrap();
                        let _ = client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                    } else {
                        let _ = client.write_all(body("plain").as_bytes()).await;
                    }
                });
            }
        });
        Self {
            address,
            asked,
            task,
        }
    }

    /// Stops listening, so connections to it are refused.
    pub(crate) async fn stop(&mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }

    pub(crate) fn system(&self) -> SystemProxy {
        self.system_except("")
    }

    /// The system sends everything but the hosts in `except` through this proxy.
    pub(crate) fn system_except(&self, except: &str) -> SystemProxy {
        SystemProxy::at(&format!("http://{}", self.address), except)
    }

    pub(crate) fn requests(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// An HTTPS server for [`NAMES`], with a certificate of its own.
pub(crate) struct Origin {
    pub(crate) address: SocketAddr,
    pub(crate) certificate: reqwest::Certificate,
    /// Every request's head, in order.
    pub(crate) asked: Heads,
    connections: Arc<AtomicUsize>,
    /// Whether connections are closed at once.
    pub(crate) refusing: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl Origin {
    /// Answers each request with what `answer` says to its first line.
    pub(crate) async fn start(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> Self {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(NAMES.map(String::from)).unwrap();
        // The client's provider, deprecated for lacking post-quantum key exchange; see `http`.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                PrivateKeyDer::from(PrivatePkcs8KeyDer::from(signing_key.serialize_der())),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let asked = Heads::default();
        let connections = Arc::<AtomicUsize>::default();
        let refusing = Arc::<AtomicBool>::default();
        let answer = Arc::new(answer);
        let task = tokio::spawn({
            let (asked, connections) = (Arc::clone(&asked), Arc::clone(&connections));
            let refusing = Arc::clone(&refusing);
            async move {
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    connections.fetch_add(1, Ordering::SeqCst);
                    if refusing.load(Ordering::SeqCst) {
                        continue;
                    }
                    let (asked, answer) = (Arc::clone(&asked), Arc::clone(&answer));
                    let acceptor = acceptor.clone();
                    tokio::spawn(async move {
                        let Ok(mut socket) = acceptor.accept(socket).await else {
                            return;
                        };
                        let Some(head) = head(&mut socket).await else {
                            return;
                        };
                        let reply = answer(head.lines().next().unwrap());
                        asked.lock().unwrap().push(head);
                        let _ = socket.write_all(reply.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    });
                }
            }
        });
        Self {
            address,
            certificate: reqwest::Certificate::from_der(cert.der()).unwrap(),
            asked,
            connections,
            refusing,
            task,
        }
    }

    pub(crate) fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

impl Drop for Origin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) fn body(text: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
        text.len()
    )
}

pub(crate) fn redirect(location: &str) -> String {
    format!(
        "HTTP/1.1 302 Found\r\nlocation: {location}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
    )
}
