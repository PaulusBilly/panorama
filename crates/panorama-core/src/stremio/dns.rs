//! Addon and account hosts are looked up over DNS-over-HTTPS first, so a network whose
//! resolver hides or redirects a host (as some ISPs do for streaming addons) still reaches it.
//! The system resolver answers whenever the secure lookup can't.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::Deserialize;

/// Resolvers reached by IP, so looking them up never needs DNS itself.
const RESOLVERS: [&str; 2] = ["https://1.1.1.1/dns-query", "https://8.8.8.8/resolve"];
const LOOKUP: Duration = Duration::from_secs(3);
const SHORTEST: Duration = Duration::from_secs(60);
const LONGEST: Duration = Duration::from_secs(30 * 60);

/// Addresses for a host, until its records expire.
type Cached = (Vec<IpAddr>, Instant);

#[derive(Clone)]
pub(super) struct SecureDns {
    client: reqwest::Client,
    cache: Arc<Mutex<HashMap<String, Cached>>>,
}

impl SecureDns {
    pub(super) fn new() -> Option<Self> {
        let client = reqwest::Client::builder()
            .use_rustls_tls()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(LOOKUP)
            .build()
            .ok()?;
        Some(Self {
            client,
            cache: Arc::default(),
        })
    }

    fn cached(&self, host: &str) -> Option<Vec<IpAddr>> {
        let cache = self.cache.lock().ok()?;
        let (addresses, until) = cache.get(host)?;
        (Instant::now() < *until).then(|| addresses.clone())
    }

    async fn secure(&self, host: &str) -> Option<Vec<IpAddr>> {
        if let Some(addresses) = self.cached(host) {
            return Some(addresses);
        }
        for resolver in RESOLVERS {
            let mut found = Vec::new();
            let mut ttl = LONGEST;
            for kind in ["A", "AAAA"] {
                let Ok(response) = self
                    .client
                    .get(resolver)
                    .query(&[("name", host), ("type", kind)])
                    .header(reqwest::header::ACCEPT, "application/dns-json")
                    .send()
                    .await
                else {
                    continue;
                };
                let Ok(answer) = response.json::<Answer>().await else {
                    continue;
                };
                let (addresses, shortest) = answer.addresses();
                found.extend(addresses);
                ttl = ttl.min(shortest);
            }
            if !found.is_empty() {
                if let Ok(mut cache) = self.cache.lock() {
                    cache.insert(host.to_owned(), (found.clone(), Instant::now() + ttl));
                }
                return Some(found);
            }
        }
        None
    }
}

impl Resolve for SecureDns {
    fn resolve(&self, name: Name) -> Resolving {
        let dns = self.clone();
        Box::pin(async move {
            let host = name.as_str().to_owned();
            if let Some(addresses) = dns.secure(&host).await {
                let addresses: Addrs = Box::new(
                    addresses
                        .into_iter()
                        .map(|address| SocketAddr::new(address, 0)),
                );
                return Ok(addresses);
            }
            let addresses: Addrs = Box::new(tokio::net::lookup_host((host, 0)).await?);
            Ok(addresses)
        })
    }
}

/// The JSON answer both resolvers give.
#[derive(Deserialize)]
pub(super) struct Answer {
    #[serde(rename = "Status")]
    status: u32,
    #[serde(rename = "Answer", default)]
    answer: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: u16,
    #[serde(rename = "TTL", default)]
    ttl: u64,
    data: String,
}

impl Answer {
    /// Address records only, skipping the CNAMEs that lead to them, with the shortest TTL
    /// kept between one and thirty minutes.
    pub(super) fn addresses(&self) -> (Vec<IpAddr>, Duration) {
        if self.status != 0 {
            return (Vec::new(), SHORTEST);
        }
        let mut ttl = LONGEST;
        let addresses = self
            .answer
            .iter()
            .filter(|record| record.kind == 1 || record.kind == 28)
            .filter_map(|record| {
                ttl = ttl.min(Duration::from_secs(record.ttl));
                record.data.parse::<IpAddr>().ok()
            })
            .filter(|address| !address.is_unspecified() && !address.is_loopback())
            .collect();
        (addresses, ttl.max(SHORTEST))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "reaches the public resolvers"]
    async fn a_live_host_resolves_securely() {
        let dns = SecureDns::new().unwrap();
        assert!(
            !dns.secure("aiostreams.elfhosted.com")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(dns.cached("aiostreams.elfhosted.com").is_some());
    }

    #[test]
    fn keeps_addresses_and_skips_the_cname_chain() {
        let answer: Answer = serde_json::from_str(
            r#"{"Status":0,"Answer":[
                {"name":"a.example","type":5,"TTL":300,"data":"b.example."},
                {"name":"b.example","type":1,"TTL":120,"data":"203.0.113.7"},
                {"name":"b.example","type":28,"TTL":600,"data":"2001:db8::7"}
            ]}"#,
        )
        .unwrap();
        let (addresses, ttl) = answer.addresses();
        assert_eq!(
            addresses,
            [
                "203.0.113.7".parse::<IpAddr>().unwrap(),
                "2001:db8::7".parse().unwrap()
            ]
        );
        assert_eq!(ttl, Duration::from_secs(120));
    }

    #[test]
    fn a_failed_or_sinkholed_answer_gives_nothing() {
        let failed: Answer = serde_json::from_str(r#"{"Status":3}"#).unwrap();
        assert!(failed.addresses().0.is_empty());
        let sinkhole: Answer =
            serde_json::from_str(r#"{"Status":0,"Answer":[{"type":1,"TTL":5,"data":"0.0.0.0"}]}"#)
                .unwrap();
        let (addresses, ttl) = sinkhole.addresses();
        assert!(addresses.is_empty());
        assert_eq!(ttl, SHORTEST);
    }
}
