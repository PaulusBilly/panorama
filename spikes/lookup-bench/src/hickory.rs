//! Hickory DNS set up four ways against the same fixtures as the current resolver.
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use futures::future::{Either, select};
use hickory_resolver::{
    TokioResolver,
    config::{
        ConnectionConfig, LookupIpStrategy, NameServerConfig, ResolveHosts, ResolverConfig,
        ResolverOpts, ServerOrderingStrategy,
    },
    net::{NetError, runtime::TokioRuntimeProvider},
    proto::rr::RecordType,
};
use tokio_rustls::rustls;

use crate::{doh::SERVER, stremio::dns::access::System};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Setup {
    /// Library defaults and `lookup_ip`; the system resolver answers when it errors.
    Default,
    /// The current resolver's query timeout, TTL bounds, cache size, resolver order and total
    /// budget, still through `lookup_ip`. Both resolvers are asked at once.
    Tuned,
    /// `Tuned` plus the parts of the current policy Hickory has no option for: 50 ms for the
    /// second family and no unspecified or loopback addresses.
    Policy,
    /// `Policy` asking one resolver at a time, so it sends as few questions as the current one.
    Serial,
}

#[derive(Clone)]
pub struct Hickory {
    resolver: TokioResolver,
    setup: Setup,
    system: System,
}

// The current resolver's defaults, see `Timing`.
const QUERY: Duration = Duration::from_secs(3);
const GRACE: Duration = Duration::from_millis(50);
const BUDGET: Duration = Duration::from_secs(4);

impl Hickory {
    pub fn new(
        setup: Setup,
        resolvers: &[SocketAddr],
        root: Option<&[u8]>,
        system: System,
    ) -> Self {
        let servers = resolvers.iter().map(|address| {
            let mut connection = ConnectionConfig::https(SERVER.into(), None);
            connection.port = address.port();
            NameServerConfig::new(address.ip(), true, vec![connection])
        });
        let mut roots = rustls::RootCertStore::empty();
        if let Some(root) = root {
            roots.add(root.to_vec().into()).unwrap();
        }
        let tls = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut options = ResolverOpts::default();
        // Nothing on this machine may change the result.
        options.use_hosts_file = ResolveHosts::Never;
        if setup != Setup::Default {
            options.timeout = QUERY;
            options.attempts = 0;
            options.ip_strategy = LookupIpStrategy::Ipv4AndIpv6;
            options.server_ordering_strategy = ServerOrderingStrategy::UserProvidedOrder;
            // 256 hosts with two record types each.
            options.cache_size = 512;
            options.positive_min_ttl = Some(Duration::from_secs(60));
            options.positive_max_ttl = Some(Duration::from_secs(30 * 60));
            if setup == Setup::Serial {
                options.num_concurrent_reqs = 1;
            }
        }
        let resolver = TokioResolver::builder_with_config(
            ResolverConfig::from_name_servers(servers.collect()),
            TokioRuntimeProvider::default(),
        )
        .with_options(options)
        .with_tls_config(tls)
        .build()
        .unwrap();
        Self {
            resolver,
            setup,
            system,
        }
    }

    pub async fn resolve(&self, host: &str) -> Option<Vec<IpAddr>> {
        // Fully qualified, so no search domain is tried.
        let name = format!("{host}.");
        let secure = async {
            match self.setup {
                Setup::Policy | Setup::Serial => self.graced(&name).await,
                _ => {
                    let found = self.resolver.lookup_ip(name.as_str()).await;
                    found
                        .map(|found| found.iter().collect())
                        .unwrap_or_default()
                }
            }
        };
        let found: Vec<IpAddr> = match self.setup {
            Setup::Default => secure.await,
            _ => tokio::time::timeout(BUDGET, secure)
                .await
                .unwrap_or_default(),
        };
        if !found.is_empty() {
            return Some(found);
        }
        let found = (self.system)(host.to_owned()).await.ok()?;
        Some(found.into_iter().map(|address| address.ip()).collect())
    }

    async fn family(&self, name: &str, kind: RecordType) -> Result<Vec<IpAddr>, NetError> {
        let found = self.resolver.lookup(name, kind).await?;
        let found = found.answers().iter().filter_map(|r| r.data.ip_addr());
        Ok(found
            .filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
            .collect())
    }

    async fn graced(&self, name: &str) -> Vec<IpAddr> {
        let a = Box::pin(self.family(name, RecordType::A));
        let aaaa = Box::pin(self.family(name, RecordType::AAAA));
        let wait = |first: &[IpAddr]| if first.is_empty() { BUDGET } else { GRACE };
        let (a, aaaa) = match select(a, aaaa).await {
            Either::Left((a, aaaa)) => {
                let a = a.unwrap_or_default();
                let aaaa = tokio::time::timeout(wait(&a), aaaa).await;
                (a, aaaa.ok().and_then(Result::ok).unwrap_or_default())
            }
            Either::Right((aaaa, a)) => {
                let aaaa = aaaa.unwrap_or_default();
                let a = tokio::time::timeout(wait(&aaaa), a).await;
                (a.ok().and_then(Result::ok).unwrap_or_default(), aaaa)
            }
        };
        [a, aaaa].concat()
    }
}
