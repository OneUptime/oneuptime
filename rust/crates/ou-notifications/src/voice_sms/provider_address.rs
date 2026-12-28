//! Where a calling or SMS provider may be reached when a configuration names its server: the
//! rules the installation has for private networks (`ALLOW_PRIVATE_NETWORK_WEBHOOKS`,
//! `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`), asked of the host as it is written and of every address
//! it has. A refusal says it in the words of Node's
//! `SSRFProtection.validateAndResolveWebhookTarget`.

use std::net::IpAddr;

use ou_http_kit::{is_forbidden_hostname, SsrfPolicy};
use url::{Host, Url};

use crate::smtp_egress::SystemResolver;
use crate::webhook_target::{allowed_webhook_target, found_addresses, http_url, RefusedTarget};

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
) -> Result<(Url, Vec<IpAddr>), RefusedTarget> {
    let resolver = &SystemResolver;
    let (parsed, host) = http_url(policy, called, url).map_err(RefusedTarget::as_written)?;
    // Unlike a webhook's, a provider's name is looked up when it has no dot, too: it can be in
    // the DNS of the server's own network and have a public address.
    let is_plain_name =
        matches!(parsed.host(), Some(Host::Domain(name)) if !is_forbidden_hostname(name));
    if !is_plain_name {
        return allowed_webhook_target(policy, resolver, called, url).await;
    }
    let addresses = found_addresses(policy, called, &host, resolver).await?;
    Ok((parsed, addresses))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::EnvSource;

    use crate::custom_channel::webhook_ssrf_policy;
    use crate::webhook_target::webhook_target;

    const PRIVATE: &str = "Webhook URL points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
    const FORBIDDEN: &str =
        "Webhook URL points to a private, loopback, or link-local address and is not allowed.";

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What an installation that sets this and nothing else allows.
    fn installation(name: &str, value: &str) -> SsrfPolicy {
        webhook_ssrf_policy(&EnvSource::from_pairs([(name, value)]))
    }

    async fn refusal(policy: &SsrfPolicy, url: &str) -> Option<String> {
        let refused = allowed_target(policy, "Webhook URL", url).await.err();
        refused.map(String::from)
    }

    #[tokio::test]
    async fn an_address_is_allowed_as_the_installation_says() -> TestResult {
        let strict = SsrfPolicy::default();
        let opened = installation("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true");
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
        let listed = installation("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "10.0.0.0/24");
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
            webhook_target(policy, "Webhook URL")
                .found("sip.example.com", Ok(addresses.to_vec()))
                .err()
        };
        let strict = SsrfPolicy::default();
        let opened = installation("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true");
        let listed = installation("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "172.18.0.0/16");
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
        let listed = installation("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "localhost");
        let found = allowed_target(&listed, "Webhook URL", "http://localhost:3500")
            .await
            .map(|(_, addresses)| addresses.iter().all(IpAddr::is_loopback));
        assert_eq!(found, Ok(true));
        let listed = installation("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "sip.invalid");
        assert_eq!(
            refusal(&listed, "http://sip.invalid").await.as_deref(),
            Some("Webhook URL hostname could not be resolved via DNS.")
        );
    }

    #[tokio::test]
    async fn what_became_of_a_host_is_not_told_where_the_network_is_not_the_projects() {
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
