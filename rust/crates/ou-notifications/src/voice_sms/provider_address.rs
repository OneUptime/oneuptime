//! Where a calling or SMS provider may be reached when a configuration names its server: the
//! rules the installation has for private networks (`ALLOW_PRIVATE_NETWORK_WEBHOOKS`,
//! `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`), asked of the host as it is written and of every address
//! it has. A refusal says it in the words of Node's
//! `SSRFProtection.validateAndResolveWebhookTarget`.

use std::net::IpAddr;

use ou_config::{should_block_private_addresses, EnvSource};
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, AddressTier, SsrfPolicy, WEBHOOK_PRIVATE_NETWORK_HINT,
};
use url::{Host, Url};

/// `url` as it is asked, and the addresses its host has: at least one, and each allowed by
/// `policy`. A request goes to one of these and does not look the host up again, since it could
/// have another address by then.
///
/// An error says why not to whoever wrote the settings, naming the server as `called`. It never
/// says which address a host has.
pub(crate) async fn allowed_target(
    policy: &SsrfPolicy,
    called: &str,
    url: &str,
) -> Result<(Url, Vec<IpAddr>), String> {
    let url = Url::parse(url.trim()).map_err(|_| {
        format!("{called} is not a valid URL. Use the full address, such as https://example.com.")
    })?;
    let scheme = url.scheme();
    if !policy
        .allowed_protocols
        .iter()
        .any(|allowed| allowed == scheme)
    {
        return Err(format!("{called} must use http or https protocol."));
    }
    let written = match url.host() {
        Some(Host::Ipv4(address)) => IpAddr::V4(address),
        Some(Host::Ipv6(address)) => IpAddr::V6(address),
        Some(Host::Domain(name)) => {
            let port = url.port_or_known_default().unwrap_or_default();
            let addresses = allowed_addresses(policy, called, name, port).await?;
            return Ok((url, addresses));
        }
        None => return Err(format!("{called} must include a host.")),
    };
    check_tier(policy, called, "points to", tier_of(policy, written))?;
    Ok((url, vec![written]))
}

/// The addresses of the host `name`, when `policy` allows it and all of them.
async fn allowed_addresses(
    policy: &SsrfPolicy,
    called: &str,
    name: &str,
    port: u16,
) -> Result<Vec<IpAddr>, String> {
    // A name the operator allows is one to trust wherever it is.
    let is_trusted = policy
        .allowlist
        .iter()
        .any(|entry| entry.matches_host(name));
    if !is_trusted && is_forbidden_hostname(name) {
        check_tier(policy, called, "points to", AddressTier::Forbidden)?;
    }
    let mut addresses: Vec<IpAddr> = Vec::new();
    match tokio::net::lookup_host((name, port)).await {
        Ok(found) => {
            for address in found.map(|found| found.ip()) {
                if !addresses.contains(&address) {
                    addresses.push(address);
                }
            }
        }
        Err(error) => tracing::warn!(%error, name, "{called} could not be looked up"),
    }
    let checked = if addresses.is_empty() {
        Err(format!("{called} hostname could not be resolved via DNS."))
    } else if is_trusted {
        Ok(())
    } else {
        check_addresses(policy, called, &addresses)
    };
    match checked {
        Ok(()) => Ok(addresses),
        Err(refusal) if may_tell_of_dns(policy, EnvSource::from_process_env().ok().as_ref()) => {
            Err(refusal)
        }
        Err(refusal) => {
            tracing::warn!(name, "{refusal}");
            Err(format!("{called} could not be reached."))
        }
    }
}

/// Whether every one of `addresses`, which a host was found at, may be reached.
fn check_addresses(policy: &SsrfPolicy, called: &str, addresses: &[IpAddr]) -> Result<(), String> {
    addresses.iter().try_for_each(|address| {
        check_tier(policy, called, "resolves to", tier_of(policy, *address))
    })
}

/// Whether a refusal may say what became of looking a host up. Where the people of a project are
/// not to learn of the network the server is in, as on OneUptime Cloud, a host that does not
/// exist is refused in the same words as one with a private address
/// (`DataSourceEgressGuard.shouldIncludeResolutionDetail`).
fn may_tell_of_dns(policy: &SsrfPolicy, environment: Option<&EnvSource>) -> bool {
    let Some(environment) = environment.filter(|_| !policy.opaque_errors) else {
        return false;
    };
    let mut warnings = Vec::new();
    let is_billed = environment.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
    !should_block_private_addresses(environment, is_billed, &mut warnings)
}

fn tier_of(policy: &SsrfPolicy, address: IpAddr) -> AddressTier {
    if policy
        .allowlist
        .iter()
        .any(|entry| entry.matches_ip(address))
    {
        AddressTier::Public
    } else {
        classify_ip(address)
    }
}

fn check_tier(
    policy: &SsrfPolicy,
    called: &str,
    verb: &str,
    tier: AddressTier,
) -> Result<(), String> {
    match tier {
        AddressTier::Public => Ok(()),
        AddressTier::Private if policy.allow_private_networks => Ok(()),
        AddressTier::Private => Err(format!(
            "{called} {verb} a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}"
        )),
        AddressTier::Forbidden => Err(format!(
            "{called} {verb} a private, loopback, or link-local address and is not allowed."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_channel::ssrf_policy_from_webhook_env;

    const PRIVATE: &str = "Webhook URL points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
    const FORBIDDEN: &str =
        "Webhook URL points to a private, loopback, or link-local address and is not allowed.";

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn refusal(policy: &SsrfPolicy, url: &str) -> Option<String> {
        allowed_target(policy, "Webhook URL", url).await.err()
    }

    #[tokio::test]
    async fn an_address_is_allowed_as_the_installation_says() -> TestResult {
        let strict = SsrfPolicy::default();
        let opened = ssrf_policy_from_webhook_env(Some("true"), None);
        for url in [
            "http://10.0.0.5:3500",
            "http://172.18.0.4",
            "http://192.168.1.1",
            "http://100.64.0.1",
            "http://[fd00::1]:3500",
            // Another way to write 10.0.0.5.
            "http://167772165/",
        ] {
            assert_eq!(
                refusal(&strict, url).await.as_deref(),
                Some(PRIVATE),
                "{url}"
            );
            assert_eq!(refusal(&opened, url).await, None, "{url}");
        }
        // The switch opens private networks, not the server itself or a cloud's metadata.
        for url in [
            "http://127.0.0.1:9999",
            "http://2130706433/",
            "http://[::1]:8080",
            "http://[::ffff:127.0.0.1]/",
            "http://169.254.169.254/latest/meta-data/",
            "http://localhost:8080",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://host.docker.internal",
        ] {
            for policy in [&strict, &opened] {
                assert_eq!(
                    refusal(policy, url).await.as_deref(),
                    Some(FORBIDDEN),
                    "{url}"
                );
            }
        }
        // One network on the list, and no other.
        let listed = ssrf_policy_from_webhook_env(None, Some("10.0.0.0/24"));
        assert_eq!(refusal(&listed, "http://10.0.0.5:3500").await, None);
        assert_eq!(
            refusal(&listed, "http://10.0.1.5:3500").await.as_deref(),
            Some(PRIVATE)
        );
        let public = "https://93.184.216.34/x";
        assert_eq!(
            allowed_target(&strict, "Webhook URL", public).await,
            Ok((Url::parse(public)?, vec!["93.184.216.34".parse()?]))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_url_that_is_none_says_so() {
        let strict = SsrfPolicy::default();
        assert_eq!(
            refusal(&strict, "not a url").await.as_deref(),
            Some("Webhook URL is not a valid URL. Use the full address, such as https://example.com.")
        );
        assert_eq!(
            refusal(&strict, "file:///etc/passwd").await.as_deref(),
            Some("Webhook URL must use http or https protocol.")
        );
        assert_eq!(
            refusal(&strict, "ftp://93.184.216.34/").await.as_deref(),
            Some("Webhook URL must use http or https protocol.")
        );
    }

    /// Every address a host was found at counts, whichever comes first, and a refusal names none.
    #[test]
    fn a_host_is_allowed_by_its_addresses() -> TestResult {
        let private = "Webhook URL resolves to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
        let forbidden = "Webhook URL resolves to a private, loopback, or link-local address and is not allowed.";
        let public: IpAddr = "93.184.216.34".parse()?;
        let sidecar: IpAddr = "172.18.0.4".parse()?;
        let loopback: IpAddr = "127.0.0.1".parse()?;
        let metadata: IpAddr = "169.254.169.254".parse()?;
        let check = |policy: &SsrfPolicy, addresses: &[IpAddr]| {
            check_addresses(policy, "Webhook URL", addresses).err()
        };
        let strict = SsrfPolicy::default();
        let opened = ssrf_policy_from_webhook_env(Some("true"), None);
        let listed = ssrf_policy_from_webhook_env(None, Some("172.18.0.0/16"));
        assert_eq!(check(&strict, &[public]), None);
        for addresses in [vec![sidecar], vec![public, sidecar]] {
            assert_eq!(check(&strict, &addresses).as_deref(), Some(private));
            assert_eq!(check(&opened, &addresses), None);
            assert_eq!(check(&listed, &addresses), None);
        }
        for addresses in [vec![loopback], vec![sidecar, metadata]] {
            assert_eq!(check(&opened, &addresses).as_deref(), Some(forbidden));
        }
        Ok(())
    }

    /// A host on the list is not asked where it is, but still has to be found.
    #[tokio::test]
    async fn a_host_on_the_list_is_trusted_wherever_it_is() {
        let listed = ssrf_policy_from_webhook_env(None, Some("localhost"));
        let found = allowed_target(&listed, "Webhook URL", "http://localhost:3500")
            .await
            .map(|(_, addresses)| addresses.iter().all(IpAddr::is_loopback));
        assert_eq!(found, Ok(true));
        let listed = ssrf_policy_from_webhook_env(None, Some("sip.invalid"));
        assert_eq!(
            refusal(&listed, "http://sip.invalid").await.as_deref(),
            Some("Webhook URL hostname could not be resolved via DNS.")
        );
    }

    #[tokio::test]
    async fn what_became_of_a_host_is_not_told_where_the_network_is_not_the_projects() {
        let told = |pairs: &[(&str, &str)]| {
            let environment = EnvSource::from_pairs(pairs.iter().copied());
            may_tell_of_dns(&SsrfPolicy::default(), Some(&environment))
        };
        assert!(told(&[]));
        assert!(!told(&[("BILLING_ENABLED", "true")]));
        assert!(!told(&[("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true")]));
        assert!(!may_tell_of_dns(&SsrfPolicy::default(), None));
        let opaque = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        assert_eq!(
            refusal(&opaque, "http://sip.invalid").await.as_deref(),
            Some("Webhook URL could not be reached.")
        );
    }
}
