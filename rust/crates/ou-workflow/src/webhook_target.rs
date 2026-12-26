//! Where a step may send a request to a URL that a workflow's author wrote: the checks of
//! Node's `SSRFProtection.ts`, refused in its words ([`OutboundTarget`]).
//!
//! Loopback, link-local and cloud metadata addresses are refused, and so are private ones unless
//! the instance's administrator allows them all (`ALLOW_PRIVATE_NETWORK_WEBHOOKS`). A name or an
//! address the administrator lists (`PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`) is allowed whatever it
//! is. A refusal names what the URL is, never the URL.

use std::net::IpAddr;

use ou_http_kit::{OutboundTarget, SsrfPolicy, WEBHOOK_PRIVATE_NETWORK_HINT};
use ou_notifications::webhook_target::RefusedTarget;
use ou_sandbox::DnsLookup;
use url::Url;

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
    pub(crate) async fn addresses_of(&self, url: &Url) -> Result<Vec<IpAddr>, RefusedTarget> {
        let target = OutboundTarget {
            label: self.label,
            policy: self.policy,
            private_network_hint: WEBHOOK_PRIVATE_NETWORK_HINT,
        };
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let written = target.written(host);
        if let Some(address) = written.map_err(RefusedTarget::as_written)? {
            return Ok(vec![address]);
        }
        let port = url.port_or_known_default().unwrap_or_default();
        let looked_up = self.dns_lookup.lookup(host, port).await;
        let was_found = looked_up.as_ref().is_ok_and(|found| !found.is_empty());
        target
            .found(host, looked_up.map_err(|error| error.to_string()))
            .map_err(|words| RefusedTarget::by_dns(self.policy, was_found, words))
    }
}
