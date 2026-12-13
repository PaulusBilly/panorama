//! The app's simulated home connection (`crates/panorama-core/tests/support/link.rs`, included
//! unmodified) between the swarm and the client, with a UDP echo "game server" on the same queue.
//!
//! Args: mbps one_way_delay_ms queue_ms seeder_addr... Prints one JSON line with the proxied
//! seeder addresses and the echo address, then serves until stdin closes.
#[path = "../../../../crates/panorama-core/tests/support/link.rs"]
mod link;

use std::{net::SocketAddr, time::Duration};
use tokio::{io::AsyncReadExt, net::UdpSocket};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mbps: f64 = args[1].parse().unwrap();
    let delay = Duration::from_millis(args[2].parse().unwrap());
    let queue = Duration::from_millis(args[3].parse().unwrap());
    let link = link::Link::new(mbps, delay, queue);
    let mut peers = Vec::new();
    for seeder in &args[4..] {
        let target: SocketAddr = seeder.parse().unwrap();
        peers.push(link.tcp(target).await.to_string());
    }
    let echo = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let echo_addr = echo.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buffer = [0; 512];
        while let Ok((length, from)) = echo.recv_from(&mut buffer).await {
            let _ = echo.send_to(&buffer[..length], from).await;
        }
    });
    let echo = link.udp(echo_addr, false).await;
    println!("{}", serde_json::json!({"peers": peers, "echo": echo.to_string()}));
    let mut sink = Vec::new();
    let _ = tokio::io::stdin().read_to_end(&mut sink).await;
    let (sent, dropped) = link.totals();
    println!("{}", serde_json::json!({"sent": sent, "dropped": dropped}));
}
