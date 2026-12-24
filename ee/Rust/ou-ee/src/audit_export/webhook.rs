//! A webhook (Node's `WebhookDestination`): each batch posted to an address of the export's
//! choosing, a log shipper or a SIEM's intake, as a JSON array of entries or with an entry on each
//! line.
//!
//! `X-OneUptime-Batch-Id` is the id of the batch's first entry, so that a batch that comes again
//! can be told from a new one. An endpoint that refuses a batch as too large gets it in halves,
//! down to one entry, each with an id of its own: `<id>-1` and `<id>-2`. Everything else that is
//! no 2xx stops the batch, to be sent again from its first entry.

use super::delivery::{hmac_sha256_bytes, AuditExportDestination, Request};
use super::delivery::{AuditExportDeliveryError, AuditExportDeliveryReceipt};
use super::files::ndjson;
use super::record::AuditExportRecord;
use crate::backup_engine::cfg_str;
use crate::backup_storage::headers_of;
use ou_domain_platform::security_event_forward::send::DestinationAnswer;
use reqwest::Method;
use url::Url;

/// What `X-OneUptime-Event` says a request is about.
const EVENT: &str = "audit-log-export";

/// The header a credential is sent in where the settings name none.
const DEFAULT_HEADER: &str = "Authorization";

/// `sha256=<hex>`, by which a receiver knows that a body came from OneUptime.
fn signature(secret: &str, body: &str) -> String {
    let signed = hmac_sha256_bytes(secret.as_bytes(), body.as_bytes());
    format!("sha256={}", hex::encode(signed))
}

/// What an endpoint that did not take a batch says of it, and what to change.
fn describe_failure(answer: &DestinationAnswer) -> String {
    let status = answer.status;
    let said = match answer.describe() {
        words if words.is_empty() => words,
        words => format!(" It said: {words}"),
    };
    match status {
        300..400 => format!("The webhook endpoint redirected to another address (HTTP {status}), and redirects are not followed. Set the URL to the address it redirects to."),
        401 | 403 => format!("The webhook endpoint refused the credential (HTTP {status}). Check the Credential, and the Header name it is sent in.{said}"),
        404 => format!("Nothing answers at this URL (HTTP 404). Check the URL.{said}"),
        405 => "The webhook endpoint does not take POST requests at this URL (HTTP 405). Check the URL.".to_string(),
        413 => "The webhook endpoint refused even one entry as too large (HTTP 413). Raise its limit on the size of a request.".to_string(),
        400 | 415 | 422 => format!("The webhook endpoint refused the body (HTTP {status}). Check that it takes the Body format this export sends.{said}"),
        408 | 429 | 500.. => format!("The webhook endpoint is busy or failing (HTTP {status}). It is retried automatically.{said}"),
        _ => format!("The webhook endpoint did not accept the audit log entries (HTTP {status}).{said}"),
    }
}

impl AuditExportDestination<'_> {
    pub(super) async fn post_to_webhook(
        &self,
        batch_id: &str,
        records: &[AuditExportRecord],
    ) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
        let url = cfg_str(self.config, "url").unwrap_or_default();
        let at = Url::parse(url).map_err(AuditExportDeliveryError::transient)?;
        // The parts still to send, the next one last.
        let mut parts = vec![(batch_id.to_string(), records)];
        while let Some((id, part)) = parts.pop() {
            let answer = self.post(&at, &id, part).await?;
            if answer.status == 413 && part.len() > 1 {
                let (first, second) = part.split_at(part.len().div_ceil(2));
                parts.push((format!("{id}-2"), second));
                parts.push((format!("{id}-1"), first));
            } else if !answer.is_ok() {
                return Err(self.refused(&answer, &describe_failure(&answer), &[]));
            }
        }
        Ok(AuditExportDeliveryReceipt::at(url))
    }

    async fn post(
        &self,
        url: &Url,
        batch_id: &str,
        records: &[AuditExportRecord],
    ) -> Result<DestinationAnswer, AuditExportDeliveryError> {
        let (body, content_type) = if cfg_str(self.config, "bodyFormat") == Some("ndjson") {
            (ndjson(records), "application/x-ndjson")
        } else {
            let lines: Vec<String> = records.iter().map(AuditExportRecord::line).collect();
            (format!("[{}]", lines.join(",")), "application/json")
        };
        let mut headers = vec![
            ("content-type", content_type.to_string()),
            ("x-oneuptime-event", EVENT.to_string()),
            ("x-oneuptime-batch-id", batch_id.to_string()),
            ("x-oneuptime-entry-count", records.len().to_string()),
        ];
        if let Some(credential) = cfg_str(self.secrets, "headerValue") {
            let name = cfg_str(self.config, "headerName");
            let name = name.unwrap_or(DEFAULT_HEADER);
            headers.push((name, credential.to_string()));
        }
        if let Some(secret) = cfg_str(self.secrets, "signingSecret") {
            headers.push(("x-oneuptime-signature", signature(secret, &body)));
        }
        let headers = headers_of(headers.iter().map(|(name, value)| (*name, value.as_str())));
        self.ask(Request {
            method: Method::POST,
            url: url.clone(),
            headers: headers.map_err(AuditExportDeliveryError::permanent)?,
            body: body.into(),
            service: "the webhook endpoint",
            hint: " Check the URL.",
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::TestResult;
    use super::super::testing::{failure, items, node, records_of, text, Export, Service};
    use super::*;
    use serde_json::json;

    /// An endpoint gets what Node sent it for the same entries: the body in the format it takes,
    /// what the headers say of it, and a batch that is too large in parts, each with an id of its
    /// own, so that a receiver that drops repeats drops none of them.
    #[tokio::test]
    async fn a_batch_is_posted_as_node_posted_it() -> TestResult {
        let node = node()?;
        let records = records_of(&node["rows"], 3);
        for sent in items(&node["webhooks"]) {
            let service = Service::start().await?;
            let url = format!("{}/audit", service.url);
            let (config, secrets) = (sent["config"].clone(), sent["secrets"].clone());
            let mut export = Export::new("webhook", config, secrets);
            export.config.insert("url".to_string(), json!(url));
            let wrote = items(&sent["requests"]);
            for request in wrote {
                let count = text(&request["headers"]["X-OneUptime-Entry-Count"]);
                let is_too_large = Some(count.parse::<u64>()?) > sent["most"].as_u64();
                service.answer(if is_too_large { 413 } else { 200 }, "");
            }
            let count = usize::try_from(sent["entries"].as_u64().unwrap_or_default())?;
            let receipt = export.destination().deliver(&records[..count], false).await;
            assert_eq!(receipt.map_err(|error| error.message)?.location, url);
            let asked = service.take_asked();
            assert_eq!(asked.len(), wrote.len());
            for (asked, wrote) in asked.iter().zip(wrote) {
                assert_eq!((&asked.method, asked.uri.path()), (&Method::POST, "/audit"));
                assert_eq!(String::from_utf8_lossy(&asked.body), text(&wrote["body"]));
                for (name, value) in wrote["headers"].as_object().into_iter().flatten() {
                    assert_eq!(asked.header(name), text(value), "{name}");
                }
            }
        }
        Ok(())
    }

    /// An endpoint that takes no batch is told of in Node's words, with what to change, and never
    /// with the credential.
    #[tokio::test]
    async fn a_refused_batch_says_what_to_change() -> TestResult {
        let node = node()?;
        let records = records_of(&node["rows"], 3);
        let service = Service::start().await?;
        let config = json!({ "url": service.url });
        let secrets = json!({ "headerValue": "credential-of-the-hook" });
        let export = Export::new("webhook", config, secrets);
        let refusals = items(&node["refusals"]).iter();
        let mut told = 0;
        for refusal in refusals.filter(|refusal| refusal["type"] == "webhook") {
            let status = refusal["status"].as_u64().unwrap_or_default();
            service.answer(u16::try_from(status)?, text(&refusal["body"]));
            let error = failure(export.destination().deliver(&records[..1], false).await)?;
            assert_eq!(error.message, text(&refusal["message"]));
            assert_eq!(json!(error.retryable), refusal["retryable"]);
            told += 1;
        }
        assert!(told > 12, "{told} refusals");
        Ok(())
    }

    /// A header no request can carry is a setting to change, and nothing is sent.
    #[tokio::test]
    async fn a_header_no_request_can_carry_is_refused() -> TestResult {
        let records = records_of(&node()?["rows"], 3);
        let service = Service::start().await?;
        for (name, credential) in [("Bad Header Name", "a"), ("X-Api-Key", "bad\r\nvalue")] {
            let config = json!({ "url": service.url, "headerName": name });
            let export = Export::new("webhook", config, json!({ "headerValue": credential }));
            let error = failure(export.destination().deliver(&records, false).await)?;
            assert!(!error.retryable, "{error:?}");
        }
        assert!(service.take_asked().is_empty());
        Ok(())
    }
}
