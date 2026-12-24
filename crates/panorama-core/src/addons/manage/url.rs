use std::fmt;

use url::{Host, Url};

use super::InstallError;

/// Validated manifest URL retaining pasted path/query bytes and redacting Debug.
#[derive(Clone)]
pub struct AddonUrl {
    raw: String,
    pub(crate) parsed: Url,
}

impl AddonUrl {
    /// Trims edges, rewrites stremio to HTTPS and rejects unsafe manifest URLs.
    pub fn parse(input: &str) -> Result<Self, InstallError> {
        let input = input.trim();
        if input.chars().count() > 2048
            || input.chars().any(|c| c.is_control() || c.is_whitespace())
            || input.contains('\\')
        {
            return Err(InstallError::InvalidUrl);
        }
        let (scheme, rest) = input.split_once("://").ok_or(InstallError::InvalidUrl)?;
        let raw = if scheme.eq_ignore_ascii_case("stremio") {
            format!("https://{rest}")
        } else if scheme.eq_ignore_ascii_case("https") {
            input.to_owned()
        } else if scheme.eq_ignore_ascii_case("http") {
            return Err(InstallError::HttpsRequired);
        } else {
            return Err(InstallError::InvalidUrl);
        };
        let authority = rest
            .split(['/', '?', '#'])
            .next()
            .ok_or(InstallError::InvalidUrl)?;
        let parsed = Url::parse(&raw).map_err(|_| InstallError::InvalidUrl)?;
        if authority.contains('@')
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.fragment().is_some()
        {
            return Err(InstallError::InvalidUrl);
        }
        if forbidden_host(&parsed) || local_name(&parsed) {
            return Err(InstallError::HttpsRequired);
        }
        if !parsed.path().ends_with("/manifest.json") {
            return Err(InstallError::InvalidUrl);
        }
        let path = rest
            .get(authority.len()..)
            .ok_or(InstallError::InvalidUrl)?
            .split(['?', '#'])
            .next()
            .ok_or(InstallError::InvalidUrl)?;
        if path.split('/').any(|segment| {
            let dots = segment.to_ascii_lowercase().replace("%2e", ".");
            dots == "." || dots == ".."
        }) {
            return Err(InstallError::InvalidUrl);
        }
        Ok(Self { raw, parsed })
    }

    /// Borrows the validated text; may contain configuration secrets, never log it.
    pub fn as_str(&self) -> &str {
        &self.raw
    }
}

/// The setup page an addon serves beside its manifest, or `None` where that would not be a
/// plain HTTPS address. The path keeps any configuration, so the page opens with it filled in.
pub(crate) fn configure_page(manifest: &Url) -> Option<Url> {
    if manifest.scheme() != "https"
        || !manifest.username().is_empty()
        || manifest.password().is_some()
    {
        return None;
    }
    let path = manifest.path().strip_suffix("/manifest.json")?;
    let mut page = manifest.clone();
    page.set_path(&format!("{path}/configure"));
    page.set_query(None);
    page.set_fragment(None);
    Some(page)
}

/// Names that only ever mean this computer or its own network.
fn local_name(url: &Url) -> bool {
    let Some(Host::Domain(name)) = url.host() else {
        return false;
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    ["localhost", "local"]
        .iter()
        .any(|local| name.rsplit('.').next() == Some(local))
}

pub(crate) fn forbidden_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => crate::destination::forbidden_address(ip.into()),
        Some(Host::Ipv6(ip)) => crate::destination::forbidden_address(ip.into()),
        Some(Host::Domain(_)) => false,
        None => true,
    }
}

impl fmt::Debug for AddonUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AddonUrl { .. }")
    }
}
