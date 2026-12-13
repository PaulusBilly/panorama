//! `size_none` plus Moka's `future` cache.
use lookup_bench::stremio::dns::access::Current;
use std::{sync::Arc, time::Duration};

#[tokio::main]
async fn main() {
    let dns = Current::new(vec![], None, Arc::new(|_| Box::pin(async { Ok(vec![]) })));
    println!("{:?}", dns.resolve("h1.test").await);
    let cache = moka::future::Cache::builder()
        .max_capacity(24)
        .time_to_live(Duration::from_secs(600))
        .build();
    let found = cache.get_with("a".to_owned(), async { Arc::new(vec![1]) });
    println!("{:?}", found.await);
}
