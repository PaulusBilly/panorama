//! What GitHub says about Panorama's releases. The newest version comes from where
//! `releases/latest` redirects, a tiny answer that can be asked often. The notes come from the
//! releases' Atom feed, asked for only when a newer version turns up. Neither is GitHub's API,
//! which allows a home 60 requests an hour, shared with everything else in it.
use super::notes::{self, Block, unescape};
use std::time::Duration;

const LATEST: &str = "https://github.com/PaulusBilly/panorama/releases/latest";
/// The newest ten releases with their notes.
const FEED: &str = "https://github.com/PaulusBilly/panorama/releases.atom";
/// Where every release's files are.
const DOWNLOADS: &str = "https://github.com/PaulusBilly/panorama/releases/download/";
/// The release page, for when no installer fits this computer.
pub const PAGE: &str = "https://github.com/PaulusBilly/panorama/releases/latest";

/// A release version, `major.minor.patch`. Pre-releases have none.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Version(u32, u32, u32);

impl Version {
    /// Reads `0.3.4` or `v0.3.4`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().trim_start_matches('v').split('.');
        let mut next = || parts.next()?.parse().ok();
        let version = Self(next()?, next()?, next()?);
        parts.next().is_none().then_some(version)
    }

    /// The version running now.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is major.minor.patch")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// One published release, as the update dialog lists it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Release {
    pub version: Version,
    /// Day it was published, as `14 Dec 2026`.
    pub date: Option<String>,
    pub notes: Vec<Block>,
    /// The installer for this computer, or its release page.
    pub installer: String,
}

#[derive(Debug)]
pub enum Error {
    Network,
    /// GitHub answered with something other than a release.
    Unexpected,
}

fn client() -> Result<reqwest::Client, Error> {
    panorama_core::http::builder()
        .user_agent(concat!("Panorama/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| Error::Network)
}

/// The newest published version.
pub async fn latest() -> Result<Version, Error> {
    let response = client()?
        .head(LATEST)
        .send()
        .await
        .map_err(|_| Error::Network)?;
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or(Error::Unexpected)?;
    version_in(location).ok_or(Error::Unexpected)
}

/// `…/releases/tag/v0.3.4` names version 0.3.4.
fn version_in(location: &str) -> Option<Version> {
    let (_, tag) = location.rsplit_once("/tag/")?;
    Version::parse(tag)
}

/// Every release newer than `after`, newest first.
pub async fn since(after: Version) -> Result<Vec<Release>, Error> {
    let body = client()?
        .get(FEED)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| Error::Network)?
        .text()
        .await
        .map_err(|_| Error::Network)?;
    releases(&body, after, std::env::consts::OS).ok_or(Error::Unexpected)
}

/// The text between the first `<name ...>` and its `</name>` in `xml`.
fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = xml.find(&format!("<{name}"))?;
    let start = open + xml[open..].find('>')? + 1;
    let end = start + xml[start..].find(&format!("</{name}>"))?;
    Some(&xml[start..end])
}

/// The releases in the Atom `feed` newer than `after`, newest first, with the installer for `os`.
/// `None` when it isn't a feed.
fn releases(feed: &str, after: Version, os: &str) -> Option<Vec<Release>> {
    if !feed.contains("<feed") {
        return None;
    }
    let mut releases: Vec<_> = feed
        .split("<entry>")
        .skip(1)
        .filter_map(|entry| {
            let entry = &entry[..entry.find("</entry>")?];
            let link = entry.split("href=\"").nth(1)?.split('"').next()?;
            let version = version_in(link).filter(|version| *version > after)?;
            let html = unescape(element(entry, "content").unwrap_or_default());
            let date = element(entry, "updated").and_then(day);
            let installer = match os {
                "macos" => Some(format!(
                    "{DOWNLOADS}v{version}/Panorama-{version}-macOS.dmg"
                )),
                "windows" => Some(format!(
                    "{DOWNLOADS}v{version}/Panorama-{version}-Windows-Setup.exe"
                )),
                _ => None,
            }
            // Only when the notes link it, so a renamed file sends people to the page instead.
            .filter(|url| html.contains(url.as_str()))
            .unwrap_or_else(|| unescape(link));
            Some(Release {
                version,
                date,
                notes: notes::parse(&html),
                installer,
            })
        })
        .collect();
    releases.sort_by_key(|release| std::cmp::Reverse(release.version));
    Some(releases)
}

/// `2026-12-14T05:34:36Z` as `14 Dec 2026`.
fn day(stamp: &str) -> Option<String> {
    let date = chrono::DateTime::parse_from_rfc3339(stamp).ok()?;
    Some(date.format("%-d %b %Y").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_not_by_text() {
        let v = |text| Version::parse(text).unwrap();
        assert!(v("0.3.10") > v("0.3.9"));
        assert!(v("v1.0.0") > v("0.99.99"));
        assert_eq!(v("v0.3.3").to_string(), "0.3.3");
        assert_eq!(Version::parse("0.3"), None);
        assert_eq!(Version::parse("0.3.4-beta"), None);
        assert_eq!(Version::parse("0.3.4.1"), None);
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn the_latest_release_is_read_from_its_redirect() {
        assert_eq!(
            version_in("https://github.com/PaulusBilly/panorama/releases/tag/v0.3.4"),
            Version::parse("0.3.4")
        );
        assert_eq!(
            version_in("https://github.com/PaulusBilly/panorama/releases"),
            None
        );
    }

    fn entry(version: &str, notes: &str) -> String {
        format!(
            "<entry><id>tag:github.com,2008:Repository/1/v{version}</id><updated>2026-12-20T05:34:36Z</updated>\
             <link rel=\"alternate\" type=\"text/html\" href=\"https://github.com/PaulusBilly/panorama/releases/tag/v{version}\"/>\
             <title>Panorama {version}</title><content type=\"html\">{}</content></entry>",
            notes
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        )
    }

    fn feed() -> String {
        let mac = "<a href=\"https://github.com/PaulusBilly/panorama/releases/download/v0.3.5/Panorama-0.3.5-macOS.dmg\">Mac</a>";
        format!(
            "<?xml version=\"1.0\"?><feed xmlns=\"http://www.w3.org/2005/Atom\"><title>x</title>{}{}{}</feed>",
            entry(
                "0.3.5",
                &format!("<p>Five &amp; more</p><h2>Download</h2><ul><li>{mac}</li></ul>")
            ),
            entry("0.3.4", ""),
            entry("0.3.3", "<p>Old</p>"),
        )
    }

    #[test]
    fn only_releases_newer_than_this_one_are_listed_newest_first() {
        let found = releases(&feed(), Version::parse("0.3.3").unwrap(), "macos").unwrap();
        let versions: Vec<_> = found.iter().map(|r| r.version.to_string()).collect();
        assert_eq!(versions, ["0.3.5", "0.3.4"]);
        assert_eq!(found[0].date.as_deref(), Some("20 Dec 2026"));
        assert_eq!(
            found[0].notes,
            [Block::Paragraph(vec![notes::Run {
                text: "Five & more".into(),
                bold: false
            }])]
        );
        assert!(
            found[0]
                .installer
                .ends_with("v0.3.5/Panorama-0.3.5-macOS.dmg")
        );
        assert!(found[1].installer.ends_with("/releases/tag/v0.3.4"));
        assert!(found[1].notes.is_empty());
    }

    #[test]
    fn an_installer_the_notes_dont_link_sends_people_to_the_page() {
        let after = Version::parse("0.3.4").unwrap();
        let windows = releases(&feed(), after, "windows").unwrap();
        assert!(windows[0].installer.ends_with("/releases/tag/v0.3.5"));
        let linux = releases(&feed(), after, "linux").unwrap();
        assert!(linux[0].installer.ends_with("/releases/tag/v0.3.5"));
        assert_eq!(releases("<html>", after, "macos"), None);
    }

    #[tokio::test]
    #[ignore = "reaches GitHub"]
    async fn github_names_the_latest_release() {
        let latest = latest().await.unwrap();
        assert!(latest >= Version::parse("0.3.3").unwrap());
        let all = since(Version::parse("0.3.0").unwrap()).await.unwrap();
        assert!(all.iter().any(|release| release.version == latest));
        let newest = all
            .iter()
            .find(|release| release.version == latest)
            .unwrap();
        assert!(!newest.notes.is_empty());
        assert!(newest.date.is_some());
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            assert!(
                newest.installer.contains("/releases/download/"),
                "{}",
                newest.installer
            );
        }
        eprintln!(
            "{} releases; {latest}: {:#?}",
            all.len(),
            newest.notes.first()
        );
    }
}
