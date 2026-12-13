//! Builds the included resolver against fixtures and reads its private state.
use super::*;

pub type System = SystemLookup;

#[derive(Clone)]
pub struct Current(SecureDns);

impl Current {
    /// Default timing. `root` is trusted as well as the built-in roots; without it the
    /// resolver's own client is used untouched.
    pub fn new(resolvers: Vec<String>, root: Option<&[u8]>, system: System) -> Self {
        let timing = Timing::default();
        let mut dns = SecureDns::build(resolvers, timing, true, system).unwrap();
        if let Some(root) = root {
            dns.client = reqwest::Client::builder()
                .use_rustls_tls()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(timing.query)
                .add_root_certificate(reqwest::Certificate::from_der(root).unwrap())
                .build()
                .unwrap();
        }
        Self(dns)
    }

    /// The path reqwest takes for every new connection.
    pub async fn resolve(&self, host: &str) -> Option<Vec<IpAddr>> {
        let found = self.0.resolve(host.parse().unwrap()).await.ok()?;
        Some(found.map(|address| address.ip()).collect())
    }

    pub fn hosts(&self) -> usize {
        self.0.lock().hosts.len()
    }
}
