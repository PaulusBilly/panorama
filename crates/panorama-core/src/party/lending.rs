//! What the host may lend: never its addon link, which can carry the host's debrid key or
//! account token in its path, but the short-lived file link that addon link redirects to.

use std::time::Duration;

use url::Url;

use super::share::{HostLink, sendable};

/// How long the addon gets to name the file link.
const WAIT: Duration = Duration::from_secs(20);

/// The file link the host's addon link redirects to, when there is one a friend may play: on
/// another site than the addon and its link, HTTPS and short enough to send. An addon that
/// answers with the film itself, or redirects within its own site, lends nothing, because
/// its link is the only way in and it may carry the host's credentials.
pub async fn lendable(link: &HostLink) -> Option<Url> {
    let client = crate::http::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WAIT)
        .build()
        .ok()?;
    let response = client
        .get(link.url().clone())
        .header(reqwest::header::RANGE, "bytes=0-0")
        .send()
        .await
        .ok()?;
    if !response.status().is_redirection() {
        return None;
    }
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)?
        .to_str()
        .ok()?;
    let target = link.url().join(location).ok()?;
    lent_target(link, target)
}

/// `target`, when it may be lent in place of `link`.
pub(super) fn lent_target(link: &HostLink, target: Url) -> Option<Url> {
    let elsewhere = |other: &Url| other.host_str() != target.host_str();
    (sendable(&target) && elsewhere(link.url()) && elsewhere(link.addon())).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> HostLink {
        HostLink::new(
            Url::parse("https://aio.example/api/v1/debrid/playback/auth/-/file/tt1/Film.mkv")
                .unwrap(),
            Url::parse("https://aio.example/stremio/config/manifest.json").unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn only_a_file_link_on_another_site_is_lent() {
        let cdn = Url::parse("https://cdn.torbox.example/dl/token/Film.mkv").unwrap();
        assert_eq!(lent_target(&link(), cdn.clone()), Some(cdn));
        let same_site = Url::parse("https://aio.example/api/v1/proxy/auth/Film.mkv").unwrap();
        assert_eq!(lent_target(&link(), same_site), None);
        let plain = Url::parse("http://cdn.torbox.example/dl/token/Film.mkv").unwrap();
        assert_eq!(lent_target(&link(), plain), None);
    }
}
