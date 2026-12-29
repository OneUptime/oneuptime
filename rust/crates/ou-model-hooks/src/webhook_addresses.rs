//! Where a webhook may be that somebody writes for OneUptime to send to, checked as it is saved
//! (Node's `SSRFProtection.validateWebhookTargetIsSafe`) and refused in Node's words.
//!
//! The server's administrator decides whether the webhooks of a project's team may be in a
//! private network (`ALLOW_PRIVATE_NETWORK_WEBHOOKS`, `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`).
//! Nothing opens a private network to a webhook that a visitor wrote.

use std::net::IpAddr;
use std::sync::Arc;

use ou_db_pg::DbError;
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, AddressTier, SsrfPolicy, WEBHOOK_PRIVATE_NETWORK_HINT,
};
use ou_sandbox::{DnsLookup, TokioDnsLookup};
use url::Url;

/// Where Microsoft Teams has its incoming webhooks (`MICROSOFT_TEAMS_WEBHOOK_DOMAINS`): Office's
/// connectors, the workflows of Teams and Power Automate's triggers, and the last two again in
/// each of Microsoft's US Government clouds.
pub const TEAMS_WEBHOOK_DOMAINS: [&str; 8] = [
    "office.com",
    "office365.com",
    "logic.azure.com",
    "environment.api.powerplatform.com",
    "logic.azure.us",
    "environment.api.gov.powerplatform.microsoft.us",
    "environment.api.high.powerplatform.microsoft.us",
    "environment.api.appsplatform.us",
];

/// Whether `raw_url` is an incoming webhook of Microsoft Teams: `https`, on one of
/// [`TEAMS_WEBHOOK_DOMAINS`] or below it, without a port or a password.
pub fn is_valid_teams_incoming_webhook_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.port().is_none()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.host_str().is_some_and(|host| {
            let host = host.trim_end_matches('.').to_ascii_lowercase();
            TEAMS_WEBHOOK_DOMAINS.iter().any(|domain| {
                host.strip_suffix(*domain)
                    .is_some_and(|below| below.is_empty() || below.ends_with('.'))
            })
        })
}

/// What a refusal adds for the webhook of somebody who signed up on a status page
/// (`SIGNED_UP_SUBSCRIBER_PRIVATE_NETWORK_HINT`): the server's settings may allow private
/// networks and still not apply.
const SIGNED_UP_SUBSCRIBER_HINT: &str =
    " This subscriber signed up on the status page, so its webhook must be on the public internet.";

/// The check of webhooks as they are saved. By default it allows public addresses only.
#[derive(Debug, Clone)]
pub struct WebhookAddresses {
    /// What the server's administrator allows the webhooks a team writes.
    policy: SsrfPolicy,
    dns: Arc<dyn DnsLookup>,
}

impl Default for WebhookAddresses {
    fn default() -> Self {
        Self::new(SsrfPolicy::default())
    }
}

impl WebhookAddresses {
    /// The check on a server whose administrator allows `policy`.
    pub fn new(policy: SsrfPolicy) -> Self {
        Self {
            policy,
            dns: Arc::new(TokioDnsLookup),
        }
    }

    /// The same, looking names up with `dns`.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_dns(mut self, dns: Arc<dyn DnsLookup>) -> Self {
        self.dns = dns;
        self
    }

    /// Refuses `webhook`, which the project's team wrote, where the server may not reach it.
    pub async fn check_a_teams(&self, webhook: &str) -> Result<(), DbError> {
        self.check_a_teams_target("Webhook URL", webhook).await
    }

    /// Refuses `address` (called `label` in any refusal), which the project's team wrote, where
    /// the server may not reach it.
    pub async fn check_a_teams_target(&self, label: &str, address: &str) -> Result<(), DbError> {
        self.check_labeled(label, &self.policy, WEBHOOK_PRIVATE_NETWORK_HINT, address)
            .await
    }

    /// Refuses `webhook` for a subscriber who signed up on a status page, whoever writes it,
    /// where it is not on the public internet.
    pub(crate) async fn check_a_signed_up_subscribers(&self, webhook: &str) -> Result<(), DbError> {
        let public_only = SsrfPolicy {
            opaque_errors: self.policy.opaque_errors,
            ..SsrfPolicy::default()
        };
        self.check_labeled(
            "Webhook URL",
            &public_only,
            SIGNED_UP_SUBSCRIBER_HINT,
            webhook,
        )
        .await
    }

    /// Refuses `address`, which an admin of the server wrote for the server itself, where no
    /// request may go. It may be in a private network, whatever projects are allowed.
    pub(crate) async fn check_an_admins(&self, address: &str) -> Result<(), DbError> {
        let private_too = SsrfPolicy {
            allow_private_networks: true,
            ..self.policy.clone()
        };
        self.check_labeled("Webhook URL", &private_too, "", address)
            .await
    }

    async fn check_labeled(
        &self,
        label: &str,
        policy: &SsrfPolicy,
        hint: &str,
        webhook: &str,
    ) -> Result<(), DbError> {
        let refused = |sentence: &str| Err(DbError::BadData(format!("{label} {sentence}")));
        let Ok(url) = Url::parse(webhook.trim()) else {
            return refused(
                "is not a valid URL. Use the full address, such as https://example.com.",
            );
        };
        let (Some(host), "http" | "https") = (url.host_str(), url.scheme()) else {
            return refused("must use http or https protocol.");
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let written = host.parse::<IpAddr>().ok();
        if policy.validate_url(url.as_str()).is_err() {
            let is_forbidden = written.map_or_else(
                || is_forbidden_hostname(host),
                |ip| classify_ip(ip) == AddressTier::Forbidden,
            );
            return refused(&not_allowed("points to", is_forbidden, hint));
        }
        // A name on the allowlist is trusted wherever it is, so it need not be found yet.
        let is_trusted = policy
            .allowlist
            .iter()
            .any(|entry| entry.matches_host(host));
        if written.is_some() || is_trusted {
            return Ok(());
        }
        let port = url.port_or_known_default().unwrap_or_default();
        let addresses = self.dns.lookup(host, port).await.unwrap_or_default();
        let problem = if addresses.is_empty() {
            Some("hostname could not be resolved via DNS.".to_string())
        } else {
            addresses
                .into_iter()
                .find(|ip| policy.validate_host_and_ips(host, &[*ip]).is_err())
                .map(|ip| {
                    let is_forbidden = classify_ip(ip) == AddressTier::Forbidden;
                    not_allowed("resolves to", is_forbidden, hint)
                })
        };
        match problem {
            None => Ok(()),
            // Which names exist in the server's own network is not told to a stranger.
            Some(_) if policy.opaque_errors => refused("could not be reached."),
            Some(problem) => refused(&problem),
        }
    }
}

fn not_allowed(verb: &str, is_forbidden: bool, hint: &str) -> String {
    if is_forbidden {
        format!("{verb} a private, loopback, or link-local address and is not allowed.")
    } else {
        format!("{verb} a private network address and is not allowed.{hint}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_http_kit::AllowlistEntry;
    use ou_sandbox::SandboxError;

    const SETTINGS: &str = " Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
    const FORBIDDEN: &str =
        "Webhook URL points to a private, loopback, or link-local address and is not allowed.";

    /// A network with three names in it.
    #[derive(Debug)]
    struct Names;

    #[async_trait]
    impl DnsLookup for Names {
        async fn lookup(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
            let address = match host {
                "hooks.example.com" => IpAddr::from([93, 184, 216, 34]),
                "hooks.corp.example" => IpAddr::from([10, 20, 30, 40]),
                "loopback.example" => IpAddr::from([127, 0, 0, 1]),
                _ => return Err(SandboxError::HttpError("no such host".to_string())),
            };
            Ok(vec![address])
        }
    }

    fn server(allow_private_networks: bool, allowlist: &[&str]) -> WebhookAddresses {
        WebhookAddresses::new(SsrfPolicy {
            allow_private_networks,
            allowlist: allowlist
                .iter()
                .filter_map(|entry| AllowlistEntry::parse(entry))
                .collect(),
            ..SsrfPolicy::default()
        })
        .with_dns(Arc::new(Names))
    }

    /// Why a webhook is refused: empty where it is not.
    fn why(checked: Result<(), DbError>) -> String {
        match checked {
            Ok(()) => String::new(),
            Err(DbError::BadData(sentence)) => sentence,
            Err(other) => format!("another error: {other}"),
        }
    }

    #[test]
    fn an_incoming_webhook_of_microsoft_teams_may_be_in_any_of_its_clouds() {
        for webhook in [
            "https://contoso.webhook.office.com/webhookb2/abc",
            "https://outlook.office.com/webhook/abc",
            "https://outlook.office365.com/webhook/abc",
            "https://prod-01.westus.logic.azure.com/workflows/abc",
            "https://default.environment.api.powerplatform.com/flows/abc",
            // GCC, GCC High and DoD.
            "https://prod-01.usgovtexas.logic.azure.us/workflows/abc",
            "https://default.environment.api.gov.powerplatform.microsoft.us/flows/abc",
            "https://default.environment.api.high.powerplatform.microsoft.us/flows/abc",
            "https://default.environment.api.appsplatform.us/flows/abc",
            " https://Contoso.Webhook.Office.com./webhookb2/abc ",
        ] {
            assert!(is_valid_teams_incoming_webhook_url(webhook), "{webhook}");
        }
        for other in [
            "http://prod-01.usgovtexas.logic.azure.us/workflows/abc",
            "https://prod-01.usgovtexas.logic.azure.us:8443/workflows/abc",
            "https://user:pw@prod-01.usgovtexas.logic.azure.us/workflows/abc",
            "https://notlogic.azure.us/workflows/abc",
            "https://portal.azure.us/workflows/abc",
            "https://default.environment.api.appsplatform.us.example.com/flows/abc",
            "https://flow.appsplatform.us/flows/abc",
            "mailto:ops@example.com",
            "not a url",
        ] {
            assert!(!is_valid_teams_incoming_webhook_url(other), "{other}");
        }
    }

    #[tokio::test]
    async fn a_teams_webhook_may_be_where_the_administrator_allows_it() {
        let closed = server(false, &[]);
        let open = server(true, &[]);
        let one_host = server(false, &["hooks.corp.example"]);
        let private = format!(
            "Webhook URL points to a private network address and is not allowed.{SETTINGS}"
        );
        let found_private = format!(
            "Webhook URL resolves to a private network address and is not allowed.{SETTINGS}"
        );
        for (webhook, where_closed) in [
            ("https://hooks.example.com/hook", ""),
            ("https://93.184.216.34/hook", ""),
            ("http://10.0.0.5/hook", private.as_str()),
            ("http://[fd00::1]:8080/hook", private.as_str()),
            ("http://hooks:8080/hook", private.as_str()),
            ("http://hooks.corp.example/hook", found_private.as_str()),
        ] {
            assert_eq!(why(closed.check_a_teams(webhook).await), where_closed);
        }
        for webhook in ["http://10.0.0.5/hook", "http://hooks.corp.example/hook"] {
            assert_eq!(why(open.check_a_teams(webhook).await), "", "{webhook}");
        }
        assert_eq!(
            why(one_host
                .check_a_teams("http://hooks.corp.example/hook")
                .await),
            ""
        );
        assert_eq!(
            why(one_host.check_a_teams("http://10.0.0.5/hook").await),
            private
        );
        // A name on the list that does not exist yet is saved all the same.
        let to_come = server(false, &["*.corp.example"]);
        assert_eq!(
            why(to_come.check_a_teams("http://new.corp.example").await),
            ""
        );

        // Nothing but the list opens the server itself or a cloud's metadata.
        for webhook in [
            "http://127.0.0.1/hook",
            "http://localhost/hook",
            "http://169.254.169.254/latest/meta-data/",
        ] {
            for server in [&closed, &open] {
                assert_eq!(why(server.check_a_teams(webhook).await), FORBIDDEN);
            }
        }
        assert_eq!(
            why(open.check_a_teams("http://loopback.example/hook").await),
            "Webhook URL resolves to a private, loopback, or link-local address and is not allowed."
        );
        for (webhook, refusal) in [
            (
                "not a url",
                "Webhook URL is not a valid URL. Use the full address, such as https://example.com.",
            ),
            (
                "ftp://hooks.example.com/hook",
                "Webhook URL must use http or https protocol.",
            ),
            (
                "mailto:ops@example.com",
                "Webhook URL must use http or https protocol.",
            ),
            (
                "http://unknown.example/hook",
                "Webhook URL hostname could not be resolved via DNS.",
            ),
        ] {
            assert_eq!(why(open.check_a_teams(webhook).await), refusal);
        }
    }

    #[tokio::test]
    async fn a_signed_up_subscribers_webhook_is_public_whatever_the_administrator_allows() {
        let open = server(true, &["10.0.0.0/8", "hooks.corp.example"]);
        let hint = " This subscriber signed up on the status page, so its webhook must be on the public internet.";
        for (webhook, refusal) in [
            ("https://hooks.example.com/hook", String::new()),
            (
                "http://10.0.0.5/hook",
                format!(
                    "Webhook URL points to a private network address and is not allowed.{hint}"
                ),
            ),
            (
                "http://hooks.corp.example/hook",
                format!(
                    "Webhook URL resolves to a private network address and is not allowed.{hint}"
                ),
            ),
            ("http://127.0.0.1/hook", FORBIDDEN.to_string()),
        ] {
            assert_eq!(
                why(open.check_a_signed_up_subscribers(webhook).await),
                refusal
            );
        }
    }

    /// Where the people of a project are strangers to the operator, a refusal does not tell a
    /// name that exists in the server's network from one that does not.
    #[tokio::test]
    async fn what_a_name_resolved_to_is_not_told_where_the_policy_keeps_it() {
        let mut quiet = server(false, &[]);
        quiet.policy.opaque_errors = true;
        for webhook in ["http://hooks.corp.example/hook", "http://unknown.example/"] {
            for checked in [
                quiet.check_a_teams(webhook).await,
                quiet.check_a_signed_up_subscribers(webhook).await,
            ] {
                assert_eq!(why(checked), "Webhook URL could not be reached.");
            }
        }
        assert_eq!(
            why(quiet
                .check_a_teams_target("SMPP server", "https://hooks.corp.example:2775")
                .await),
            "SMPP server could not be reached."
        );
        assert_eq!(
            why(server(false, &[])
                .check_a_teams_target("SNPP server", "https://10.0.0.5:444")
                .await),
            format!(
                "SNPP server points to a private network address and is not allowed.{SETTINGS}"
            )
        );
    }
}
