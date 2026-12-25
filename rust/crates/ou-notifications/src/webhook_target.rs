//! Where a webhook that a person named may be sent: the rules the installation has for private
//! networks ([`webhook_ssrf_policy`](crate::custom_channel::webhook_ssrf_policy)), asked of the
//! host as it is written and of every address it has. A refusal says it in the words of Node's
//! `SSRFProtection.validateAndResolveWebhookTarget`.

use std::net::IpAddr;

use ou_http_kit::{OutboundTarget, SsrfPolicy, WEBHOOK_PRIVATE_NETWORK_HINT};
use url::Url;

use crate::smtp_egress::HostResolver;

/// What the address of a project's Mattermost server is called when it is refused.
pub const MATTERMOST_SERVER_ADDRESS: &str = "Mattermost server address";

/// What the address of a project's Matrix homeserver is called when it is refused.
pub const MATRIX_HOMESERVER_ADDRESS: &str = "Matrix homeserver address";

/// `url` as it is asked, and the addresses its host has, looked up with `resolver`: at least one,
/// and each allowed by `policy`. A request goes to one of these and does not look the host up
/// again, since it could have another address by then.
///
/// An error says why not to whoever wrote the URL, which it calls `called`. It never says which
/// address a host has.
pub async fn allowed_webhook_target(
    policy: &SsrfPolicy,
    resolver: &dyn HostResolver,
    called: &str,
    url: &str,
) -> Result<(Url, Vec<IpAddr>), String> {
    let (url, host) = http_url(policy, called, url)?;
    let target = webhook_target(policy, called);
    if let Some(address) = target.written(&host)? {
        return Ok((url, vec![address]));
    }
    let addresses = target.found(&host, resolver.resolve(&host).await)?;
    Ok((url, addresses))
}

/// The check of an address that is `called` this, under the webhook settings.
pub(crate) fn webhook_target<'a>(policy: &'a SsrfPolicy, called: &'a str) -> OutboundTarget<'a> {
    OutboundTarget {
        label: called,
        policy,
        private_network_hint: WEBHOOK_PRIVATE_NETWORK_HINT,
    }
}

/// `url` and its host, without the brackets of an IPv6 address; or why it is no URL to ask.
pub(crate) fn http_url(
    policy: &SsrfPolicy,
    called: &str,
    url: &str,
) -> Result<(Url, String), String> {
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
    let host = url
        .host_str()
        .ok_or_else(|| format!("{called} must include a host."))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    Ok((url, host))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_config::EnvSource;

    use crate::custom_channel::webhook_ssrf_policy;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A DNS that finds every name at these addresses, or none.
    #[derive(Debug)]
    struct Finds(Vec<IpAddr>);

    #[async_trait]
    impl HostResolver for Finds {
        async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
            if self.0.is_empty() {
                return Err("NXDOMAIN".to_string());
            }
            Ok(self.0.clone())
        }
    }

    /// Why a webhook to `url` is not sent by an installation with this one setting, by what DNS
    /// says of its name: nothing, an internal, a local and a public address.
    async fn refusals(
        setting: (&str, &str),
        url: &str,
    ) -> Result<[Option<String>; 4], Box<dyn std::error::Error>> {
        let policy = webhook_ssrf_policy(&EnvSource::from_pairs([setting]));
        let mut said = [None, None, None, None];
        for (said, address) in said.iter_mut().zip([
            None,
            Some("10.0.3.7"),
            Some("127.0.0.1"),
            Some("93.184.216.34"),
        ]) {
            let found = address.map(str::parse).transpose()?;
            let dns = Finds(found.into_iter().collect());
            *said = allowed_webhook_target(&policy, &dns, "Webhook URL", url)
                .await
                .err();
        }
        Ok(said)
    }

    /// `#17279`: a name of the server's own network and one that does not exist are refused in
    /// the same words where private addresses are blocked for the whole installation; elsewhere
    /// the reason is told, and the setting.
    #[tokio::test]
    async fn what_became_of_a_name_is_told_only_where_the_network_is_the_readers_own() -> TestResult
    {
        let url = "https://db.internal.example.com/hook";
        let hidden = Some("Webhook URL could not be reached.".to_string());
        for setting in ["BILLING_ENABLED", "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES"] {
            assert_eq!(
                refusals((setting, "true"), url).await?,
                [hidden.clone(), hidden.clone(), hidden.clone(), None],
                "{setting}"
            );
        }
        let forbidden = Some("Webhook URL resolves to a private, loopback, or link-local address and is not allowed.".to_string());
        let not_found = Some("Webhook URL hostname could not be resolved via DNS.".to_string());
        assert_eq!(
            refusals(("BILLING_ENABLED", "false"), url).await?,
            [
                not_found.clone(),
                Some("Webhook URL resolves to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.".to_string()),
                forbidden.clone(),
                None
            ]
        );
        assert_eq!(
            refusals(("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"), url).await?,
            [not_found, None, forbidden, None]
        );
        Ok(())
    }

    /// What is said of a name without a dot, or of an address, is the same whatever DNS holds: it
    /// is not looked up.
    #[tokio::test]
    async fn what_the_url_shows_is_refused_before_anything_is_looked_up() -> TestResult {
        let private = "Webhook URL points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
        for url in [
            "http://jenkins/hook",
            "http://10.0.3.7/hook",
            "http://[fd00::7]/",
        ] {
            for said in refusals(("BILLING_ENABLED", "true"), url).await? {
                assert_eq!(said.as_deref(), Some(private), "{url}");
            }
        }
        Ok(())
    }
}
