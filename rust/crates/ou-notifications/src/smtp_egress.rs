//! Which SMTP servers a project's email may reach, as Node's `DataSourceEgressGuard`
//! (`Common/Server/Utils/DataSource/EgressGuard.ts`) decides it for `MailService`: the
//! host of a project's own SMTP server is resolved once, every address it resolves to
//! is checked, and the email goes only to those addresses.
//!
//! Loopback, link-local, cloud metadata, multicast and reserved addresses are never
//! reached; private networks, shared and benchmarking ranges and documentation
//! addresses are not reached either where the server is told to keep off them
//! (`shouldBlockPrivateAddresses`: `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, or billing).

use std::fmt;
use std::net::IpAddr;

use async_trait::async_trait;

/// The address checks, shared with every other address a project member names.
pub use ou_http_kit::egress::{check_address, ip_literal, BlockedAddress};

/// What the SMTP check calls the server in its messages (`targetLabel`).
pub const SMTP_SERVER_LABEL: &str = "SMTP server";

/// Where host names are looked up (`resolveFunction`; the system's resolver by
/// default).
#[async_trait]
pub trait HostResolver: Send + Sync + fmt::Debug {
    /// Every address `host` resolves to, or why it does not resolve.
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String>;
}

/// The system's resolver (`getaddrinfo`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

#[async_trait]
impl HostResolver for SystemResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let found = tokio::net::lookup_host((host, 0))
            .await
            .map_err(|error| error.to_string())?;
        Ok(found.map(|address| address.ip()).collect())
    }
}

/// How the SMTP check is made: whether private networks are kept off, and whether
/// its messages say what a host resolved to (`includeResolvedAddressInError`, which
/// is said only where private networks are not kept off).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EgressPolicy {
    /// `shouldBlockPrivateAddresses`.
    pub block_private_addresses: bool,
    /// `shouldIncludeResolutionDetail`.
    pub include_resolution_detail: bool,
}

impl EgressPolicy {
    /// The policy of a server that blocks private networks or not, saying what a host
    /// resolved to only where it does not (Node's default).
    pub const fn new(block_private_addresses: bool) -> Self {
        Self {
            block_private_addresses,
            include_resolution_detail: !block_private_addresses,
        }
    }
}

/// The addresses `host` may be reached at, or why it may not be, in Node's words
/// (`assertHostnameAllowed`: an `EgressGuardException`, a `BadDataException`).
pub async fn allowed_addresses(
    host: &str,
    label: &str,
    policy: EgressPolicy,
    resolver: &dyn HostResolver,
) -> Result<Vec<IpAddr>, String> {
    if host.is_empty() {
        return Err(format!("{label} host is required."));
    }
    let bare = host.strip_prefix('[').unwrap_or(host);
    let bare = bare.strip_suffix(']').unwrap_or(bare);
    let block = policy.block_private_addresses;
    if let Some(ip) = ip_literal(bare) {
        return match check_address(ip, block) {
            Some(blocked) => Err(format!(
                "{label} host {bare} is not allowed: {}.",
                blocked.reason
            )),
            None => Ok(vec![ip]),
        };
    }
    let detail = policy.include_resolution_detail;
    let unreachable = format!("{label} host {bare} could not be reached.");
    let lower = label.to_lowercase();
    let addresses = match resolver.resolve(bare).await {
        Ok(addresses) => addresses,
        Err(_) if !detail => return Err(unreachable),
        Err(error) => return Err(format!("Could not resolve {lower} host {bare}: {error}")),
    };
    if addresses.is_empty() {
        return Err(if detail {
            format!("Could not resolve {lower} host {bare}.")
        } else {
            unreachable
        });
    }
    let blocked = addresses
        .iter()
        .find_map(|ip| check_address(*ip, block).map(|blocked| (ip, blocked)));
    match blocked {
        None => Ok(addresses),
        Some(_) if !detail => Err(unreachable),
        Some((ip, blocked)) => Err(format!(
            "{label} host {bare} resolves to {ip}, which is not allowed: {}.",
            blocked.reason
        )),
    }
}
