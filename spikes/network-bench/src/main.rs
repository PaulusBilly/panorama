//! What each way of admitting a request costs, over loopback and alone.
use network_bench::{
    Again, client,
    net::{Network, Priority},
    request, server,
};
use std::time::{Duration, Instant};
use tower::{ServiceBuilder, ServiceExt};

const COUNT: usize = 5000;

#[tokio::main(worker_threads = 2)]
async fn main() {
    let (address, _) = server().await;
    let client = client();
    let tower = ServiceBuilder::new()
        .concurrency_limit(8)
        .retry(Again(0))
        .timeout(Duration::from_secs(8))
        .service(client.clone());
    let network = Network::default();
    println!("| round | admission | µs a request |");
    println!("|---|---|---|");
    for round in 1..=3 {
        for way in ["none", "net.rs", "tower"] {
            let started = Instant::now();
            for _ in 0..COUNT {
                let response = match way {
                    "tower" => tower
                        .clone()
                        .oneshot(request(address, "0/200"))
                        .await
                        .unwrap(),
                    _ => {
                        let _turn = (way == "net.rs")
                            .then(|| network.class(Priority::Visible))
                            .map(async |class| class.admit().await);
                        let _turn = match _turn {
                            Some(turn) => Some(turn.await),
                            None => None,
                        };
                        client.execute(request(address, "0/200")).await.unwrap()
                    }
                };
                response.bytes().await.unwrap();
            }
            let each = started.elapsed().as_secs_f64() * 1e6 / COUNT as f64;
            println!("| {round} | {way} | {each:.1} |");
        }
    }
    let started = Instant::now();
    for _ in 0..1_000_000 {
        drop(network.class(Priority::Visible).admit().await);
    }
    println!(
        "\nnet.rs alone: {:.0} ns a turn",
        started.elapsed().as_secs_f64() * 1000.0
    );
}
