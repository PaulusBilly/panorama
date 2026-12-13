//! A simulated home connection for measurements: every byte coming down shares one queue with a
//! fixed rate, delay and size. Included by path; not a test target of its own.
//!
//! What is real: the sockets, the programs at both ends, and the bytes. What is simulated: the
//! queue, the delay, and TCP's response to them. A loopback connection sees neither loss nor
//! delay, so [`Link::tcp`] keeps a Reno-style window per connection itself: slow start, halving
//! when the queue overflows, one round trip per lost segment. The client's own receive buffer
//! stays real, as does whatever it absorbs when the program reads slowly.
#![allow(dead_code)]

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{Notify, mpsc},
    time::Instant,
};

const SEGMENT: usize = 1448;
/// Segments are queued this many at a time, as a network card would batch them.
const BATCH: usize = 4 * SEGMENT;
const FIRST_WINDOW: f64 = 10.0 * SEGMENT as f64;

pub struct Link {
    state: Mutex<State>,
    /// Each way.
    delay: Duration,
    /// Bytes waiting before arrivals are dropped.
    queue: f64,
}

struct State {
    /// Bytes a second.
    rate: f64,
    busy_until: Instant,
    sent: u64,
    dropped: u64,
}

impl Link {
    pub fn new(mbps: f64, delay: Duration, queue: Duration) -> Arc<Self> {
        let rate = mbps * 125_000.0;
        Arc::new(Self {
            state: Mutex::new(State {
                rate,
                busy_until: Instant::now(),
                sent: 0,
                dropped: 0,
            }),
            delay,
            queue: rate * queue.as_secs_f64(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn set_rate(&self, mbps: f64) {
        self.state().rate = mbps * 125_000.0;
    }

    /// Bytes carried and dropped so far.
    pub fn totals(&self) -> (u64, u64) {
        let state = self.state();
        (state.sent, state.dropped)
    }

    /// Queues `bytes`; when they arrive, or `None` if the queue was full.
    pub fn send(&self, bytes: usize) -> Option<Instant> {
        let now = Instant::now();
        let mut state = self.state();
        let start = state.busy_until.max(now);
        let waiting = start.duration_since(now).as_secs_f64() * state.rate;
        if waiting + bytes as f64 > self.queue {
            state.dropped += bytes as u64;
            return None;
        }
        state.sent += bytes as u64;
        state.busy_until = start + Duration::from_secs_f64(bytes as f64 / state.rate);
        Some(state.busy_until + self.delay)
    }

    /// Listens on loopback and carries each connection to `target` through the link.
    pub async fn tcp(self: &Arc<Self>, target: SocketAddr) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let link = self.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let link = link.clone();
                tokio::spawn(async move {
                    let Ok(server) = TcpStream::connect(target).await else {
                        return;
                    };
                    link.carry(client, server).await;
                });
            }
        });
        address
    }

    async fn carry(self: Arc<Self>, client: TcpStream, server: TcpStream) {
        let _ = (client.set_nodelay(true), server.set_nodelay(true));
        let opened = Instant::now();
        let delay = self.delay;
        let (mut client_read, mut client_write) = client.into_split();
        let (mut server_read, mut server_write) = server.into_split();
        // Requests go up unqueued, only delayed; the first also waits out the handshake.
        let up = async {
            let (sender, mut receiver) = mpsc::channel::<(Instant, Vec<u8>)>(64);
            let read = async move {
                let mut buffer = vec![0; 16 * 1024];
                loop {
                    let length = client_read.read(&mut buffer).await.unwrap_or(0);
                    if length == 0 {
                        break;
                    }
                    let due = (Instant::now() + delay).max(opened + 3 * delay);
                    if sender.send((due, buffer[..length].to_vec())).await.is_err() {
                        break;
                    }
                }
            };
            let write = async {
                while let Some((due, bytes)) = receiver.recv().await {
                    tokio::time::sleep_until(due).await;
                    if server_write.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
            };
            tokio::join!(read, write);
        };
        let window = Arc::new(Window::default());
        let (sender, mut receiver) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
        let down = async {
            let mut cut_at = None::<Instant>;
            loop {
                let mut buffer = vec![0; BATCH];
                let length = server_read.read(&mut buffer).await.unwrap_or(0);
                if length == 0 {
                    break;
                }
                buffer.truncate(length);
                window.room(length).await;
                let due = loop {
                    if let Some(due) = self.send(length) {
                        break due;
                    }
                    // Lost: one halving per round trip, and the segment goes again after it.
                    let now = Instant::now();
                    if cut_at.is_none_or(|at| now.duration_since(at) > 2 * delay) {
                        cut_at = Some(now);
                        window.cut();
                    }
                    tokio::time::sleep(2 * delay).await;
                };
                if sender.send((due, buffer)).is_err() {
                    break;
                }
            }
            drop(sender);
        };
        let deliver = async {
            while let Some((due, bytes)) = receiver.recv().await {
                tokio::time::sleep_until(due).await;
                // Blocks once the client's real receive buffer is full, as its window would.
                if client_write.write_all(&bytes).await.is_err() {
                    break;
                }
                let (window, length) = (window.clone(), bytes.len());
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    window.acknowledge(length);
                });
            }
            receiver.close();
            let _ = client_write.shutdown().await;
        };
        // A client that has gone ends everything; a server that has finished is delivered first.
        tokio::select! {
            () = up => {}
            ((), ()) = async { tokio::join!(down, deliver) } => {}
        }
    }

    /// A UDP address whose packets reach `target` through the link, and whose answers return.
    /// Down is toward whoever sends here, or toward `target` if `down_to_target`.
    pub async fn udp(self: &Arc<Self>, target: SocketAddr, down_to_target: bool) -> SocketAddr {
        let front = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let address = front.local_addr().unwrap();
        let link = self.clone();
        tokio::spawn(async move {
            let mut peers = HashMap::<SocketAddr, mpsc::UnboundedSender<(Instant, Vec<u8>)>>::new();
            let mut buffer = vec![0; 65536];
            loop {
                let Ok((length, from)) = front.recv_from(&mut buffer).await else {
                    continue;
                };
                let onward = match peers.get(&from) {
                    Some(onward) => onward.clone(),
                    None => {
                        let local = if target.is_ipv6() {
                            "[::1]:0"
                        } else {
                            "127.0.0.1:0"
                        };
                        let back = Arc::new(UdpSocket::bind(local).await.unwrap());
                        back.connect(target).await.unwrap();
                        let onward = sends(back.clone(), None);
                        let returns = sends(front.clone(), Some(from));
                        let link = link.clone();
                        tokio::spawn(async move {
                            let mut buffer = vec![0; 65536];
                            loop {
                                let Ok(length) = back.recv(&mut buffer).await else {
                                    continue;
                                };
                                link.pass(!down_to_target, &buffer[..length], &returns);
                            }
                        });
                        peers.insert(from, onward.clone());
                        onward
                    }
                };
                link.pass(down_to_target, &buffer[..length], &onward);
            }
        });
        address
    }

    fn pass(&self, down: bool, bytes: &[u8], to: &mpsc::UnboundedSender<(Instant, Vec<u8>)>) {
        let due = if down {
            // Headers count on the wire.
            self.send(bytes.len() + 28)
        } else {
            Some(Instant::now() + self.delay)
        };
        if let Some(due) = due {
            let _ = to.send((due, bytes.to_vec()));
        }
    }
}

fn sends(
    socket: Arc<UdpSocket>,
    to: Option<SocketAddr>,
) -> mpsc::UnboundedSender<(Instant, Vec<u8>)> {
    let (sender, mut receiver) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    tokio::spawn(async move {
        while let Some((due, bytes)) = receiver.recv().await {
            tokio::time::sleep_until(due).await;
            let _ = match to {
                Some(to) => socket.send_to(&bytes, to).await,
                None => socket.send(&bytes).await,
            };
        }
    });
    sender
}

struct Window {
    /// Window, threshold where growth slows, and bytes not yet acknowledged.
    sizes: Mutex<(f64, f64, f64)>,
    changed: Notify,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            sizes: Mutex::new((FIRST_WINDOW, f64::INFINITY, 0.0)),
            changed: Notify::new(),
        }
    }
}

impl Window {
    async fn room(&self, bytes: usize) {
        loop {
            let changed = self.changed.notified();
            {
                let mut sizes = self.sizes.lock().unwrap();
                if sizes.2 == 0.0 || sizes.2 + bytes as f64 <= sizes.0 {
                    sizes.2 += bytes as f64;
                    return;
                }
            }
            changed.await;
        }
    }

    fn acknowledge(&self, bytes: usize) {
        let mut sizes = self.sizes.lock().unwrap();
        let bytes = bytes as f64;
        sizes.2 -= bytes;
        sizes.0 += if sizes.0 < sizes.1 {
            bytes
        } else {
            SEGMENT as f64 * bytes / sizes.0
        };
        drop(sizes);
        self.changed.notify_one();
    }

    fn cut(&self) {
        let mut sizes = self.sizes.lock().unwrap();
        sizes.0 = (sizes.0 / 2.0).max(2.0 * BATCH as f64);
        sizes.1 = sizes.0;
    }
}
