//! Where a step may connect that names a server itself, not a webhook: a mail or an IRC server,
//! or the token URL of an OAuth 2.0 variable. The checks and the words are those of Node's
//! `DataSourceEgressGuard`, which the mail service has too ([`addresses_allowed_by`]).

use std::net::IpAddr;

use async_trait::async_trait;
use ou_http_kit::SsrfPolicy;
use ou_notifications::smtp_egress::{addresses_allowed_by, HostResolver};
use ou_sandbox::DnsLookup;

/// A step's lookup of host names, for a connection to `port`.
#[derive(Debug)]
struct StepLookup<'a> {
    dns_lookup: &'a dyn DnsLookup,
    port: u16,
}

#[async_trait]
impl HostResolver for StepLookup<'_> {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let found = self.dns_lookup.lookup(host, self.port).await;
        found.map_err(|error| error.to_string())
    }
}

/// The addresses a connection to `host` may go to, or why it may not be made, which calls the
/// server `label`: "IRC server". The connection has to go to one of them.
pub(crate) async fn allowed_server_addresses(
    label: &str,
    (host, port): (&str, u16),
    policy: &SsrfPolicy,
    dns_lookup: &dyn DnsLookup,
) -> Result<Vec<IpAddr>, String> {
    let resolver = StepLookup { dns_lookup, port };
    let allowed = addresses_allowed_by(policy, host, label, &resolver).await;
    allowed.map_err(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_step_context::StaticDns;
    use ou_http_kit::AllowlistEntry;

    /// Why a connection to `host` is not made, or the addresses it goes to, where the name is
    /// found at `address`.
    async fn asked(
        host: &str,
        address: Option<[u8; 4]>,
        policy: &SsrfPolicy,
    ) -> Result<Vec<IpAddr>, String> {
        let dns = StaticDns(address.map(|address| vec![IpAddr::from(address)]));
        allowed_server_addresses("IRC server", (host, 6697), policy, &dns).await
    }

    fn refusal(words: &str) -> Result<Vec<IpAddr>, String> {
        Err(format!("IRC server host {words}"))
    }

    /// `#17279`: the same of a name that does not exist and of one in the server's own network,
    /// where private addresses are blocked; elsewhere why, as Node's guard says it.
    #[tokio::test]
    async fn a_server_is_told_of_only_where_the_network_is_the_readers_own() {
        let strangers = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        let own = SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        };
        let name = "irc.example.com";
        let hidden = refusal("irc.example.com could not be reached.");
        for address in [None, Some([10, 0, 3, 7]), Some([127, 0, 0, 1])] {
            assert_eq!(
                asked(name, address, &strangers).await,
                hidden,
                "{address:?}"
            );
        }
        assert_eq!(
            asked(name, None, &own).await,
            Err("Could not resolve irc server host irc.example.com: irc.example.com does not resolve".to_string())
        );
        assert_eq!(
            asked(name, Some([127, 0, 0, 1]), &own).await,
            refusal(
                "irc.example.com resolves to 127.0.0.1, which is not allowed: loopback address."
            )
        );
        let internal = Ok(vec![IpAddr::from([10, 0, 3, 7])]);
        assert_eq!(asked(name, Some([10, 0, 3, 7]), &own).await, internal);
        // An address is refused for what it is, wherever it is written.
        assert_eq!(
            asked("10.0.3.7", None, &strangers).await,
            refusal("10.0.3.7 is not allowed: private network address.")
        );
    }

    #[tokio::test]
    async fn a_server_the_administrator_names_is_reached_wherever_it_is() {
        let policy = SsrfPolicy {
            allowlist: AllowlistEntry::parse("irc.example.com")
                .into_iter()
                .collect(),
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        let local = Some([127, 0, 0, 1]);
        assert_eq!(
            asked("irc.example.com", local, &policy).await,
            Ok(vec![IpAddr::from([127, 0, 0, 1])])
        );
        assert!(asked("other.example.com", local, &policy).await.is_err());
    }
}
