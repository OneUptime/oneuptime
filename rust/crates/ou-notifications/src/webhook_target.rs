//! Where a webhook that a person named may be sent: the rules the installation has for private
//! networks ([`webhook_ssrf_policy`](crate::custom_channel::webhook_ssrf_policy)), asked of the
//! host as it is written and of every address it has. A refusal says it in the words of Node's
//! `SSRFProtection.validateAndResolveWebhookTarget`.

use std::fmt;
use std::net::IpAddr;

use ou_http_kit::{OutboundTarget, SsrfPolicy, WEBHOOK_PRIVATE_NETWORK_HINT};
use url::Url;

use crate::smtp_egress::HostResolver;

/// What the address of a project's Mattermost server is called when it is refused.
pub const MATTERMOST_SERVER_ADDRESS: &str = "Mattermost server address";

/// What the address of a project's Matrix homeserver is called when it is refused.
pub const MATRIX_HOMESERVER_ADDRESS: &str = "Matrix homeserver address";

/// Why nothing is sent to an address a person named: as text, what whoever wrote it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedTarget {
    pub words: String,
    /// Whether it may be reached another time: its host was not found now. Where people are not
    /// told what a host was found to be, a host that is not allowed passes as well, since it
    /// would be told apart by it.
    pub may_pass: bool,
}

impl RefusedTarget {
    /// The refusal of an address by what is written there.
    pub(crate) fn as_written(words: String) -> Self {
        Self {
            words,
            may_pass: false,
        }
    }

    /// The refusal, in these `words`, of a host that DNS found, or did not find.
    fn by_dns(policy: &SsrfPolicy, was_found: bool, words: String) -> Self {
        Self {
            words,
            may_pass: policy.opaque_errors || !was_found,
        }
    }
}

impl fmt::Display for RefusedTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.words)
    }
}

impl From<RefusedTarget> for String {
    fn from(refused: RefusedTarget) -> Self {
        refused.words
    }
}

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
) -> Result<(Url, Vec<IpAddr>), RefusedTarget> {
    let (url, host) = http_url(policy, called, url).map_err(RefusedTarget::as_written)?;
    let target = webhook_target(policy, called);
    if let Some(address) = target.written(&host).map_err(RefusedTarget::as_written)? {
        return Ok((url, vec![address]));
    }
    let addresses = found_addresses(policy, called, &host, resolver).await?;
    Ok((url, addresses))
}

/// The addresses `resolver` finds `host` at, when `policy` allows each of them.
pub(crate) async fn found_addresses(
    policy: &SsrfPolicy,
    called: &str,
    host: &str,
    resolver: &dyn HostResolver,
) -> Result<Vec<IpAddr>, RefusedTarget> {
    let looked_up = resolver.resolve(host).await;
    let was_found = looked_up.as_ref().is_ok_and(|found| !found.is_empty());
    webhook_target(policy, called)
        .found(host, looked_up)
        .map_err(|words| RefusedTarget::by_dns(policy, was_found, words))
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
                .err()
                .map(String::from);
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

    /// What was to go to a name that was not found is sent another time, and not to one that is
    /// not allowed. Where the two read the same, they are treated the same.
    #[tokio::test]
    async fn a_name_that_is_not_found_now_may_be_found_later() -> TestResult {
        let url = "https://hooks.example.com/page";
        for (setting, passes) in [
            (("BILLING_ENABLED", "false"), [true, false]),
            (("BILLING_ENABLED", "true"), [true, true]),
        ] {
            let policy = webhook_ssrf_policy(&EnvSource::from_pairs([setting]));
            for (found, passes) in [Vec::new(), vec!["127.0.0.1".parse()?]]
                .into_iter()
                .zip(passes)
            {
                let refused =
                    allowed_webhook_target(&policy, &Finds(found), "Webhook URL", url).await;
                assert_eq!(
                    refused.err().map(|it| it.may_pass),
                    Some(passes),
                    "{setting:?}"
                );
            }
            let refused =
                allowed_webhook_target(&policy, &Finds(Vec::new()), "Webhook URL", "no URL").await;
            assert_eq!(refused.err().map(|it| it.may_pass), Some(false));
        }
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
