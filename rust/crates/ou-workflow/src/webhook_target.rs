//! Where a step may send a request to a URL that a workflow's author wrote: the checks of
//! Node's `SSRFProtection.ts`, refused in its words.
//!
//! Loopback, link-local and cloud metadata addresses are refused, and so are private ones unless
//! the instance's administrator allows them all (`ALLOW_PRIVATE_NETWORK_WEBHOOKS`). A name or an
//! address the administrator lists (`PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`) is allowed whatever it
//! is. A refusal names what the URL is, never the URL.

use std::net::IpAddr;

use ou_http_kit::{
    classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier, SsrfPolicy,
    WEBHOOK_PRIVATE_NETWORK_HINT,
};
use ou_sandbox::DnsLookup;
use url::{Host, Url};

/// The check of one step's URL.
pub(crate) struct WebhookTarget<'a> {
    /// What the URL is called in a refusal: "Webhook URL".
    pub(crate) label: &'a str,
    /// What the instance's administrator allows.
    pub(crate) policy: &'a SsrfPolicy,
    /// What the URL's name is looked up with.
    pub(crate) dns_lookup: &'a dyn DnsLookup,
}

impl WebhookTarget<'_> {
    /// The addresses a request to `url` may go to, or why it may not be sent. The request must
    /// go to one of them: the name could mean another address by the time it is looked up again.
    pub(crate) async fn addresses_of(&self, url: &Url) -> Result<Vec<IpAddr>, String> {
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let host_allowlisted = self
            .policy
            .allowlist
            .iter()
            .any(|entry| entry.matches_host(host));
        let literal = match url.host() {
            Some(Host::Ipv4(address)) => Some(IpAddr::V4(address)),
            Some(Host::Ipv6(address)) => Some(IpAddr::V6(address)),
            _ => host.parse::<IpAddr>().ok(),
        };
        if !host_allowlisted {
            let tier = match literal {
                _ if is_forbidden_hostname(host) => AddressTier::Forbidden,
                Some(ip) => self.tier_of(ip),
                None if is_private_hostname(host) => AddressTier::Private,
                None => AddressTier::Public,
            };
            if let Some(refusal) = self.refusal(tier, "points to") {
                return Err(refusal);
            }
        }
        if let Some(ip) = literal {
            return Ok(vec![ip]);
        }
        let resolved = self.look_up(url).await?;
        if !host_allowlisted {
            let refused = resolved
                .iter()
                .find_map(|ip| self.refusal(self.tier_of(*ip), "resolves to"));
            if let Some(refusal) = refused {
                return Err(if self.policy.opaque_errors {
                    self.not_reached()
                } else {
                    refusal
                });
            }
        }
        Ok(resolved)
    }

    fn tier_of(&self, ip: IpAddr) -> AddressTier {
        if self
            .policy
            .allowlist
            .iter()
            .any(|entry| entry.matches_ip(ip))
        {
            AddressTier::Public
        } else {
            classify_ip(ip)
        }
    }

    fn refusal(&self, tier: AddressTier, verb: &str) -> Option<String> {
        let label = self.label;
        match tier {
            AddressTier::Public => None,
            AddressTier::Private if self.policy.allow_private_networks => None,
            AddressTier::Private => Some(format!(
                "{label} {verb} a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}"
            )),
            AddressTier::Forbidden => Some(format!(
                "{label} {verb} a private, loopback, or link-local address and is not allowed."
            )),
        }
    }

    async fn look_up(&self, url: &Url) -> Result<Vec<IpAddr>, String> {
        let name = url.host_str().unwrap_or_default();
        let port = url.port_or_known_default().unwrap_or_default();
        match self.dns_lookup.lookup(name, port).await {
            Ok(addresses) if !addresses.is_empty() => Ok(addresses),
            _ if self.policy.opaque_errors => Err(self.not_reached()),
            _ => Err(format!(
                "{} hostname could not be resolved via DNS.",
                self.label
            )),
        }
    }

    /// What is said of a name where the reason would tell the author about a network that is
    /// not theirs (`SsrfPolicy::opaque_errors`).
    fn not_reached(&self) -> String {
        format!("{} could not be reached.", self.label)
    }
}
