//! The current resolver alone: the baseline for `size_hickory` and `size_moka`.
use lookup_bench::stremio::dns::access::Current;
use std::sync::Arc;

#[tokio::main]
async fn main() {
    let dns = Current::new(vec![], None, Arc::new(|_| Box::pin(async { Ok(vec![]) })));
    println!("{:?}", dns.resolve("h1.test").await);
}
