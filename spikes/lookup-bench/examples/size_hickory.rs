//! `size_none` plus Hickory.
use lookup_bench::{
    hickory::{Hickory, Setup},
    stremio::dns::access::Current,
};
use std::sync::Arc;

#[tokio::main]
async fn main() {
    let dns = Current::new(vec![], None, Arc::new(|_| Box::pin(async { Ok(vec![]) })));
    println!("{:?}", dns.resolve("h1.test").await);
    let system = Arc::new(|_| -> futures::future::BoxFuture<_> { Box::pin(async { Ok(vec![]) }) });
    let dns = Hickory::new(Setup::Policy, &[], None, system);
    println!("{:?}", dns.resolve("h1.test").await);
}
