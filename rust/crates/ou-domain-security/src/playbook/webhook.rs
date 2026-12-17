//! A step that hands the case to a URL (`SecurityPlaybookActions.sendWebhook`): a `POST` of it as
//! JSON, named `security.case.playbook`, to an address the server may reach, tried again when the
//! receiver was not reached or asks for it.

use super::actions::{Outcome, StepContext};
use ou_domain_platform::live_data_source::resolve_and_validate_url;
use ou_domain_platform::security_detection::default_ssrf_policy;
use ou_markdown::FeedMarkdown;
use ou_notifications::messaging_push::{send_signed_webhook, WEBHOOK_RETRY_DELAYS};
use serde_json::Value;

const EVENT_TYPE: &str = "security.case.playbook";

/// Sends the case to the step's URL.
///
/// # Errors
///
/// Why it was not sent, or not taken.
pub async fn send(context: &StepContext<'_>) -> Result<Outcome, String> {
    let url = context.step.text("url");
    let checks_its_own_way = context.step.config.get("allowSelfSignedCertificates")
        == Some(&Value::Bool(true))
        || !context.step.text("caCertificate").is_empty();
    if checks_its_own_way {
        return Err(format!("The webhook could not be sent to {url}: this OneUptime server does not check a webhook's server with the step's own certificate settings yet (https://github.com/OneUptime/oneuptime/issues/14511)."));
    }
    let payload = context.payload().await?;
    let policy = default_ssrf_policy(context.deps);
    let (parsed, addresses) = resolve_and_validate_url(url, &policy)
        .await
        .map_err(|error| format!("The webhook could not be sent to {url}: {error}"))?;
    let delivery = send_signed_webhook(
        &policy,
        url,
        addresses,
        None,
        Some(EVENT_TYPE),
        &payload,
        WEBHOOK_RETRY_DELAYS,
    )
    .await
    .map_err(|error| format!("The webhook could not be sent to {url}: {error}"))?;
    if !delivery.delivered {
        return Err(match delivery.error {
            Some(error) => format!("The webhook could not be sent to {url}: {error}"),
            None => format!("The webhook could not be sent to {url}."),
        });
    }
    let host = match (parsed.host_str(), parsed.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        (None, _) => url.to_string(),
    };
    let summary = FeedMarkdown::builder()
        .lit("Sent the case to the webhook at **")
        .text(&host)
        .lit("**.")
        .build();
    Ok(Outcome::succeeded(summary))
}
