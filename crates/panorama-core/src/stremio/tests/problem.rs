use std::{net::SocketAddr, sync::Arc};

use reqwest::dns::{Name, Resolve, Resolving};

use super::tls::TlsMock;
use crate::stremio::problem::{self, Cause, recent_problems};

async fn cause(client: &reqwest::Client, url: &str) -> Cause {
    Cause::of(&client.get(url).send().await.unwrap_err())
}

struct Hidden;

impl Resolve for Hidden {
    fn resolve(&self, _: Name) -> Resolving {
        Box::pin(async { Err(std::io::Error::other("no such host").into()) })
    }
}

#[tokio::test]
async fn a_refused_connection_and_a_hidden_host_are_told_apart() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed: SocketAddr = listener.local_addr().unwrap();
    drop(listener);
    let client = reqwest::Client::new();
    assert_eq!(
        cause(&client, &format!("http://{closed}/manifest.json")).await,
        Cause::Refused
    );
    let client = reqwest::Client::builder()
        .dns_resolver(Arc::new(Hidden))
        .build()
        .unwrap();
    assert_eq!(
        cause(&client, "http://addon.test/manifest.json").await,
        Cause::NotFound
    );
}

#[tokio::test]
async fn the_system_verifier_turns_away_a_certificate_nothing_trusts() {
    let server = TlsMock::start().await;
    let client = crate::http::builder().build().unwrap();
    assert_eq!(
        cause(&client, server.base.as_str()).await,
        Cause::Certificate
    );
}

#[tokio::test]
async fn the_app_s_client_checks_certificates_with_the_system_and_can_look_up_securely() {
    // The app names the real API; only a loopback override is a test's own setup.
    let api: url::Url = "https://api.strem.io".parse().unwrap();
    let (client, dns) = crate::stremio::fetch::client(Some(&api)).unwrap();
    assert!(dns.is_some());
    let server = TlsMock::start().await;
    assert_eq!(
        cause(&client, server.base.as_str()).await,
        Cause::Certificate
    );
    let local: url::Url = "http://127.0.0.1:9/".parse().unwrap();
    assert!(
        crate::stremio::fetch::client(Some(&local))
            .unwrap()
            .1
            .is_none()
    );
}

#[test]
fn problems_keep_the_host_only_and_count_repeats_newest_first() {
    // Other tests record too, so only this test's hosts are looked at.
    let (addon, api) = ("problems-addon.test", "problems-api.test");
    problem::record(Some(addon), Cause::Reset);
    problem::record(Some(api), Cause::status(503));
    problem::record(Some(addon), Cause::Reset);
    problem::record(None, Cause::Other);
    let problems = recent_problems()
        .into_iter()
        .filter(|problem| [addon, api].contains(&problem.host.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(problems.len(), 2);
    assert_eq!(
        (
            problems[0].host.as_str(),
            problems[0].cause,
            problems[0].count
        ),
        (addon, Cause::Reset, 2)
    );
    assert_eq!(problems[1].cause, Cause::Status(503));
    assert_eq!(Cause::status(429), Cause::RateLimited);
}

#[tokio::test]
#[ignore = "reaches the internet"]
async fn the_app_s_client_reaches_a_real_addon() {
    let api: url::Url = "https://api.strem.io".parse().unwrap();
    let (client, _) = crate::stremio::fetch::client(Some(&api)).unwrap();
    let response = client
        .get("https://aiostreams.elfhosted.com/stremio/manifest.json")
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "{}", response.status());
}
