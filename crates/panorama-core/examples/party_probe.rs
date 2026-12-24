//! Direct-only generated data. Run without arguments for five loopback peers.
//! For a trusted LAN, run with each machine's own private IPv4 address and
//! exchange the printed pairing lines privately. Both ends must confirm.
use anyhow::{Context, Result, bail, ensure};
use iroh::{
    Endpoint, EndpointAddr, EndpointId,
    endpoint::{Connection, PortmapperConfig, presets},
};
use panorama_core::media::proxy::CHUNK_BYTES;
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    time::{Duration, Instant},
};
use tokio::time::timeout;

const ALPN: &[u8] = b"panorama/probe/1";
const LIMIT: Duration = Duration::from_secs(15);
const SIZE: usize = CHUNK_BYTES as usize;

async fn bind(ip: Ipv4Addr) -> Result<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .clear_relay_transports()
        .clear_ip_transports()
        .bind_addr(SocketAddrV4::new(ip, 0))?
        .portmapper_config(PortmapperConfig::Disabled)
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await?)
}

async fn accept(ep: &Endpoint, expected: EndpointId) -> Result<Connection> {
    let conn = ep.accept().await.context("listener closed")?.await?;
    ensure!(conn.remote_id() == expected, "unpaired peer");
    Ok(conn)
}

async fn serve(conn: &Connection, data: &[u8], interrupt: bool) -> Result<()> {
    let (mut tx, mut rx) = conn.accept_bi().await?;
    let mut request = [0];
    rx.read_exact(&mut request).await?;
    ensure!(request == [1], "unknown request");
    if interrupt {
        tx.write_all(&data[..4096]).await?;
        let mut ack = [0];
        rx.read_exact(&mut ack).await?;
        conn.close(1u32.into(), b"simulated outage");
    } else {
        tx.write_all(data).await?;
        tx.finish()?;
        let mut ack = [0; 2];
        rx.read_exact(&mut ack).await?;
        ensure!(ack == [2, 3], "missing confirmation");
    }
    Ok(())
}

async fn fetch(conn: &Connection, expected: &[u8]) -> Result<Vec<u8>> {
    let (mut tx, mut rx) = conn.open_bi().await?;
    tx.write_all(&[1]).await?;
    let mut data = vec![0; SIZE];
    rx.read_exact(&mut data[..4096]).await?;
    tx.write_all(&[2]).await?;
    rx.read_exact(&mut data[4096..]).await?;
    ensure!(
        rx.read_to_end(0).await?.is_empty() && data == expected,
        "invalid chunk"
    );
    tx.write_all(&[3]).await?;
    tx.finish()?;
    Ok(data)
}

async fn measure(conn: &Connection, data: &[u8]) -> Result<Vec<u8>> {
    let start = Instant::now();
    let bytes = fetch(conn, data).await?;
    let elapsed = start.elapsed();
    let stats = conn.stats();
    let path = conn.paths();
    let selected = path.iter().find(|p| p.is_selected()).context("no path")?;
    ensure!(selected.is_ip(), "expected direct");
    println!(
        "direct {:.1} Mbps, RTT {:?}, local QUIC lost {}/{}",
        SIZE as f64 * 8e-6 / elapsed.as_secs_f64(),
        selected.rtt(),
        stats.lost_packets,
        stats.sent_packets
    );
    Ok(bytes)
}

async fn recover(routes: &[&Connection], data: &[u8]) -> Result<(usize, Vec<u8>)> {
    let deadline = tokio::time::Instant::now() + LIMIT;
    for (index, route) in routes.iter().enumerate() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let budget = remaining / (routes.len() - index) as u32;
        if let Ok(Ok(bytes)) = timeout(budget, fetch(route, data)).await {
            return Ok((index, bytes));
        }
    }
    bail!("chunk unavailable")
}

async fn local(data: &[u8]) -> Result<()> {
    let mut peers = Vec::new();
    for _ in 0..5 {
        peers.push(bind(Ipv4Addr::LOCALHOST).await?);
    }
    let mut links = std::collections::BTreeMap::new();
    let mut cached = None;
    for i in 0..5 {
        for j in i + 1..5 {
            let addr = EndpointAddr::new(peers[j].id()).with_ip_addr(peers[j].bound_sockets()[0]);
            let start = Instant::now();
            let (a, b) = timeout(LIMIT, async {
                tokio::try_join!(
                    async { Ok(peers[i].connect(addr, ALPN).await?) },
                    accept(&peers[j], peers[i].id())
                )
            })
            .await??;
            println!("{i} <-> {j} setup {:?}", start.elapsed());
            let (bytes, _) = timeout(LIMIT, async {
                tokio::try_join!(measure(&a, data), serve(&b, data, false))
            })
            .await??;
            let (reverse, _) = timeout(LIMIT, async {
                tokio::try_join!(measure(&b, data), serve(&a, data, false))
            })
            .await??;
            if (i, j) == (0, 1) {
                cached = Some(reverse);
            }
            drop(bytes);
            links.insert((i, j), (a, b));
        }
    }
    // Rotate suppliers every round while all five peers send and receive.
    // Only the request changes route. The ten connections stay open.
    let mut chunk = data.to_vec();
    let started = Instant::now();
    for round in 0..20 {
        chunk[0] = round + 1;
        let transfers = (0..5).map(|receiver| {
            let sender = (receiver + 1 + usize::from(round % 4)) % 5;
            let (client, server) = if receiver < sender {
                let (a, b) = &links[&(receiver, sender)];
                (a, b)
            } else {
                let (a, b) = &links[&(sender, receiver)];
                (b, a)
            };
            let payload = chunk.as_slice();
            async move {
                tokio::try_join!(fetch(client, payload), serve(server, payload, false))?;
                Ok::<_, anyhow::Error>(())
            }
        });
        timeout(LIMIT, futures::future::try_join_all(transfers)).await??;
    }
    println!(
        "100 concurrent-round transfers verified in {:?}, no reconnects",
        started.elapsed()
    );
    // Peer 2 tries 0, then peer 1's verified copy. Reuse existing links.
    let (host, guest) = &links[&(0, 2)];
    let (helper, alternate) = &links[&(1, 2)];
    let cache = cached.context("helper missing")?;
    let routes = [guest, alternate];
    let ((winner, bytes), _, _) = timeout(LIMIT, async {
        tokio::try_join!(
            recover(&routes, data),
            serve(host, data, true),
            serve(helper, &cache, false)
        )
    })
    .await??;
    ensure!(winner == 1 && bytes == data);
    alternate.close(1u32.into(), b"helper left");
    ensure!(recover(&routes, data).await.is_err());
    println!(
        "PASS: 10 direct pairs, 20 verified transfers, interrupted chunk recovered from helper, exhausted routes returned unavailable"
    );
    for ep in peers {
        ep.close().await;
    }
    Ok(())
}

async fn pair(ip: Ipv4Addr, data: &[u8]) -> Result<()> {
    ensure!(
        ip.is_private() || ip.is_loopback(),
        "use a local private IPv4 address"
    );
    let ep = bind(ip).await?;
    println!("Pair privately: {} {}", ep.id(), ep.bound_sockets()[0]);
    println!("Paste the trusted peer's pairing line (ID and address only):");
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    let (id, addr) = input
        .trim()
        .split_once(' ')
        .context("expected ID and address")?;
    let id: EndpointId = id.parse()?;
    let addr: SocketAddrV4 = addr.parse()?;
    ensure!(
        id != ep.id()
            && addr.port() != 0
            && (addr.ip().is_private() || (ip.is_loopback() && addr.ip().is_loopback())),
        "invalid peer"
    );
    let dial = ep.id() < id;
    let start = Instant::now();
    let conn = timeout(LIMIT, async {
        if dial {
            Ok(ep
                .connect(EndpointAddr::new(id).with_ip_addr(addr.into()), ALPN)
                .await?)
        } else {
            accept(&ep, id).await
        }
    })
    .await??;
    println!(
        "{} elapsed {:?} (listener includes pairing wait)",
        if dial { "dial" } else { "accept" },
        start.elapsed()
    );
    timeout(LIMIT, async {
        tokio::try_join!(measure(&conn, data), serve(&conn, data, false))
    })
    .await??;
    ep.close().await;
    Ok(())
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let data: Vec<_> = (0..SIZE).map(|n| (n ^ (n >> 8)) as u8).collect();
    match std::env::args().nth(1) {
        None => local(&data).await,
        Some(ip) => pair(ip.parse()?, &data).await,
    }
}
