//! Where a request to an address that a person wrote may go, and what is said when it may not:
//! the checks of Node's `SSRFProtection`, in its words.
//!
//! What DNS answered about a name is told only where the network is the reader's own. With
//! [`SsrfPolicy::opaque_errors`] a name that does not exist and a name of the server's own
//! network are refused in the same words. No refusal names the address a name was found at: that
//! is in the debug log.

use crate::ssrf::{
    classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier, SsrfPolicy,
};
use std::net::IpAddr;

/// The check of one address that a person wrote. Its caller looks the name up.
#[derive(Debug, Clone, Copy)]
pub struct OutboundTarget<'a> {
    /// What the address is called in a refusal: "Webhook URL".
    pub label: &'a str,
    /// What the instance's administrator allows.
    pub policy: &'a SsrfPolicy,
    /// What can reach a private address: the end of a refusal of one, which starts with a space.
    pub private_network_hint: &'a str,
}

impl OutboundTarget<'_> {
    /// The IP address `host` is, or `None` for a name, which is still to be looked up
    /// ([`Self::found`]); or why `host` is refused as it is written. It has no brackets.
    pub fn written(&self, host: &str) -> Result<Option<IpAddr>, String> {
        let address = host.parse::<IpAddr>().ok();
        let tier = if self.is_named_by_operator(host) {
            AddressTier::Public
        } else if is_forbidden_hostname(host) {
            AddressTier::Forbidden
        } else if let Some(address) = address {
            self.tier_of(address)
        } else if is_private_hostname(host) {
            AddressTier::Private
        } else {
            AddressTier::Public
        };
        match self.refusal(tier, "points to") {
            Some(refusal) => Err(refusal),
            None => Ok(address),
        }
    }

    /// The addresses the name `host` was found at, each once, when every one of them may be
    /// reached; or why not. The request has to go to one of them: the name could mean another
    /// address by the time it is looked up again.
    pub fn found(
        &self,
        host: &str,
        looked_up: Result<Vec<IpAddr>, String>,
    ) -> Result<Vec<IpAddr>, String> {
        let not_found = || format!("{} hostname could not be resolved via DNS.", self.label);
        let found = looked_up.map_err(|error| {
            self.refused_by_dns(
                not_found(),
                &format!("{host} could not be resolved - {error}"),
            )
        })?;
        let mut addresses: Vec<IpAddr> = Vec::with_capacity(found.len());
        for address in found {
            if !addresses.contains(&address) {
                addresses.push(address);
            }
        }
        if addresses.is_empty() {
            return Err(
                self.refused_by_dns(not_found(), &format!("{host} resolved to no addresses"))
            );
        }
        if self.is_named_by_operator(host) {
            return Ok(addresses);
        }
        for address in &addresses {
            let tier = self.tier_of(*address);
            if let Some(refusal) = self.refusal(tier, "resolves to") {
                let kind = match tier {
                    AddressTier::Private => "a private network address",
                    AddressTier::Forbidden | AddressTier::Public => "which is forbidden",
                };
                let cause = format!("{host} resolved to {address}, {kind}");
                return Err(self.refused_by_dns(refusal, &cause));
            }
        }
        Ok(addresses)
    }

    /// Whether the administrator allows `host` by its name, wherever it is.
    fn is_named_by_operator(&self, host: &str) -> bool {
        self.policy
            .allowlist
            .iter()
            .any(|entry| entry.matches_host(host))
    }

    fn tier_of(&self, address: IpAddr) -> AddressTier {
        let is_listed = self
            .policy
            .allowlist
            .iter()
            .any(|entry| entry.matches_ip(address));
        if is_listed {
            AddressTier::Public
        } else {
            classify_ip(address)
        }
    }

    /// Why an address of `tier` is refused, if it is: the one written "points to" it, or it
    /// "resolves to" it.
    fn refusal(&self, tier: AddressTier, verb: &str) -> Option<String> {
        let label = self.label;
        match tier {
            AddressTier::Public => None,
            AddressTier::Private if self.policy.allow_private_networks => None,
            AddressTier::Private => Some(format!(
                "{label} {verb} a private network address and is not allowed.{}",
                self.private_network_hint
            )),
            AddressTier::Forbidden => Some(format!(
                "{label} {verb} a private, loopback, or link-local address and is not allowed."
            )),
        }
    }

    /// A refusal that DNS decided: `detail`, or the one sentence for every reason where it would
    /// tell of a network that is not the reader's (`refuseResolvedHost`).
    fn refused_by_dns(&self, detail: String, cause: &str) -> String {
        tracing::debug!("SSRFProtection: {cause}.");
        if self.policy.opaque_errors {
            format!("{} could not be reached.", self.label)
        } else {
            detail
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssrf::AllowlistEntry;

    const HINT: &str = " Ask your administrator.";

    fn target(policy: &SsrfPolicy) -> OutboundTarget<'_> {
        OutboundTarget {
            label: "Webhook URL",
            policy,
            private_network_hint: HINT,
        }
    }

    fn address(text: &str) -> IpAddr {
        text.parse()
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
    }

    /// What the check says of a name that has no address, an internal, a local and a public one.
    fn said_of_names(policy: &SsrfPolicy) -> [Option<String>; 5] {
        let found = |addresses: &[&str]| Ok(addresses.iter().map(|text| address(text)).collect());
        [
            Err("NXDOMAIN".to_string()),
            Ok(Vec::new()),
            found(&["10.0.3.7"]),
            found(&["93.184.216.34", "127.0.0.1"]),
            found(&["93.184.216.34"]),
        ]
        .map(|looked_up| target(policy).found("db.example.com", looked_up).err())
    }

    #[test]
    fn a_name_is_explained_only_where_the_network_is_the_readers_own() {
        let says = |text: String| Some(format!("Webhook URL {text}"));
        assert_eq!(
            said_of_names(&SsrfPolicy::default()),
            [
                says("hostname could not be resolved via DNS.".into()),
                says("hostname could not be resolved via DNS.".into()),
                says(format!(
                    "resolves to a private network address and is not allowed.{HINT}"
                )),
                says(
                    "resolves to a private, loopback, or link-local address and is not allowed."
                        .into()
                ),
                None,
            ]
        );
        let strangers = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        let not_reached = says("could not be reached.".into());
        assert_eq!(
            said_of_names(&strangers),
            [
                not_reached.clone(),
                not_reached.clone(),
                not_reached.clone(),
                not_reached,
                None
            ]
        );
    }

    #[test]
    fn what_is_written_is_refused_for_what_it_shows() {
        let strangers = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        let private =
            format!("Webhook URL points to a private network address and is not allowed.{HINT}");
        let forbidden =
            "Webhook URL points to a private, loopback, or link-local address and is not allowed.";
        for (host, said) in [
            ("10.0.0.5", Err(private.as_str())),
            ("fd00::1", Err(private.as_str())),
            ("redis", Err(private.as_str())),
            ("api.default.svc.cluster.local", Err(private.as_str())),
            ("127.0.0.1", Err(forbidden)),
            ("169.254.169.254", Err(forbidden)),
            ("localhost", Err(forbidden)),
            ("metadata.google.internal", Err(forbidden)),
            ("93.184.216.34", Ok(Some(address("93.184.216.34")))),
            ("hooks.example.com", Ok(None)),
        ] {
            for policy in [&SsrfPolicy::default(), &strangers] {
                let checked = target(policy).written(host);
                assert_eq!(
                    checked.as_ref().map_err(String::as_str),
                    said.as_ref().map_err(|said| *said),
                    "{host}"
                );
            }
        }
    }

    #[test]
    fn what_the_administrator_names_is_reached_wherever_it_is() {
        let listed = SsrfPolicy {
            allowlist: ["hooks.example.com", "10.0.0.0/24"]
                .into_iter()
                .filter_map(AllowlistEntry::parse)
                .collect(),
            ..SsrfPolicy::default()
        };
        let local = vec![address("127.0.0.1")];
        assert_eq!(
            target(&listed).found("hooks.example.com", Ok(local.clone())),
            Ok(local)
        );
        // Each address once, in the order they were found.
        let twice = ["10.0.0.9", "10.0.0.5", "10.0.0.9"].map(address).to_vec();
        assert_eq!(
            target(&listed).found("db.example.com", Ok(twice)),
            Ok(vec![address("10.0.0.9"), address("10.0.0.5")])
        );
        assert_eq!(
            target(&listed).written("10.0.0.5"),
            Ok(Some(address("10.0.0.5")))
        );
        assert!(target(&listed).written("10.0.1.5").is_err());
    }
}
