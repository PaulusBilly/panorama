use std::net::SocketAddr;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use super::ImageError;

pub(super) use crate::destination::forbidden_address;

pub(super) fn filter_addresses(
    addresses: impl Iterator<Item = SocketAddr>,
) -> Result<Addrs, ImageError> {
    let addresses: Vec<_> = addresses
        .filter(|address| !forbidden_address(address.ip()))
        .collect();
    if addresses.is_empty() {
        return Err(ImageError::Network);
    }
    Ok(Box::new(addresses.into_iter()))
}

pub(super) struct SafeDns;

impl Resolve for SafeDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 0)).await?;
            filter_addresses(addresses).map_err(Into::into)
        })
    }
}
