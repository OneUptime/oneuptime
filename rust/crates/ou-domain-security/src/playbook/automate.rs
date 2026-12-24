//! The steps that hand the case on (`SecurityPlaybookActions.sendWebhook` and `runWorkflow`): the
//! case as JSON ([`StepContext::case_payload`]), sent to the address a step names or to a
//! workflow's own Webhook trigger.
//!
//! A webhook is sent as every webhook of the project is (`WebhookService`): never for a project a
//! master admin blocked, only to an address the server's private-network rules allow, dialed at
//! the address that was checked, without following a redirect, signed with the step's own secret
//! ([`ou_domain_platform::security_playbook_webhook`]) and kept in the project's webhook log by
//! its scheme and host alone. The receiver's certificate is checked as the step says: as every
//! request checks one, by the step's CA certificate alone, or not at all (#10440). A receiver
//! that does not answer 2xx did not take the case, and the step fails saying so.

use super::actions::{said, Outcome, StepContext};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_domain_platform::security_case_values::StateRow;
use ou_domain_platform::security_playbook_webhook::{signing_secret, WebhookStep};
use ou_http_kit::tls::is_certificate_pem;
use ou_notifications::blocked_projects::not_sent_reason;
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_notifications::messaging_push::{
    is_retryable_webhook_status, send_signed_webhook_checked, CertificateRefusal,
    CheckedWebhookDelivery, WebhookCertificateCheck,
};
use ou_notifications::smtp_egress::SystemResolver;
use ou_notifications::webhook_address::{mask_webhook_address, mask_webhook_address_in};
use ou_notifications::webhook_target::allowed_webhook_target;
use ou_workers::user_notifications::truncated_for_webhook_log;
use serde_json::{json, Value};
use sqlx::Row;
use std::time::Duration;
use uuid::Uuid;

/// What a step's webhook says it is (`X-OneUptime-Event`).
pub const WEBHOOK_EVENT: &str = "security.case.playbook";
/// The waits before a webhook is sent again (`WEBHOOK_RETRY_BASE_DELAY_MS`, doubled).
const WEBHOOK_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];
/// The most of a webhook's body its log keeps (`MAX_LOGGED_BODY_LENGTH`).
const LOGGED_BODY_LIMIT: usize = 2_000;
/// The longest status message a webhook log keeps.
const LOGGED_STATUS_LIMIT: usize = 500;
/// The trigger a workflow a playbook can start begins with (`triggerId`).
const WEBHOOK_TRIGGER_ID: &str = "webhook";

/// A date of the case as the payload carries it: `toISOString`, or `null`.
fn date_value(at: Option<DateTime<Utc>>) -> Value {
    at.map_or(Value::Null, |at| {
        json!(at.to_rfc3339_opts(SecondsFormat::Millis, true))
    })
}

/// The first `limit` characters of `text`.
fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// The most a CA certificate a step holds may take (`HTTP_STEP_CA_CERTIFICATE_MAX_LENGTH`).
const CA_CERTIFICATE_MAX_LENGTH: usize = 64 * 1024;

/// Why the step's CA certificate is refused before anything is sent, in Node's words
/// (`getCaCertificatePemProblem`, `HTTP_STEP_CA_CERTIFICATE_PROBLEM_MESSAGES`): a private key, a
/// text over 64 KB, or no certificate in PEM - none at all, or one that does not parse. A save
/// refuses each already; this is for a step stored before it did.
pub fn ca_certificate_refusal(pem: &str) -> Option<&'static str> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let holds_private_key = pem.match_indices("-----BEGIN ").any(|(at, begin)| {
        let rest = &pem[at + begin.len()..];
        rest.find("-----").is_some_and(|end| {
            let name = &rest[..end];
            name.ends_with("PRIVATE KEY")
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b' ')
        })
    });
    if holds_private_key {
        return Some("This step's CA certificate holds a private key, so the request was not sent. Under the step's More fields, paste only the certificate, and keep the key on the server.");
    }
    if pem.encode_utf16().count() > CA_CERTIFICATE_MAX_LENGTH {
        return Some("This step's CA certificate is longer than 64 KB, so the request was not sent. Under the step's More fields, paste only the certificate of the CA that signed the server's certificate.");
    }
    // Each certificate, from its BEGIN line to its END line, must parse as one.
    let mut blocks = Vec::new();
    let mut rest = pem;
    while let Some(start) = rest.find(BEGIN) {
        let from = &rest[start..];
        let Some(end) = from[BEGIN.len()..].find(END) else {
            break;
        };
        let length = BEGIN.len() + end + END.len();
        blocks.push(&from[..length]);
        rest = &from[length..];
    }
    if blocks.is_empty() || !blocks.iter().all(|block| is_certificate_pem(block)) {
        return Some("This step's CA certificate is not a certificate in PEM, so the request was not sent. Under the step's More fields, paste the CA's certificate, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----.");
    }
    None
}

/// How a step checks its receiver's certificate (`getHttpStepCertificateSettings`): not at all
/// when it allows self-signed certificates, else by its CA certificate alone when it has one,
/// else as every request checks one.
fn certificate_check(config: &serde_json::Map<String, Value>) -> WebhookCertificateCheck {
    if config.get("allowSelfSignedCertificates") == Some(&Value::Bool(true)) {
        return WebhookCertificateCheck::Skipped;
    }
    match config
        .get("caCertificate")
        .and_then(Value::as_str)
        .map(str::trim)
    {
        Some(pem) if !pem.is_empty() => WebhookCertificateCheck::ByCaCertificate(pem.to_string()),
        _ => WebhookCertificateCheck::AsEveryRequest,
    }
}

/// What a receiver's refused certificate says, the safer way out first (`getHttpStepCertificateFailureMessage`).
pub fn certificate_refusal_message(
    refusal: CertificateRefusal,
    host: &str,
    has_ca_certificate: bool,
) -> String {
    match refusal {
        CertificateRefusal::Untrusted if has_ca_certificate => "The server's certificate is not signed by the step's CA certificate, so the request was not sent. Under the step's More fields, paste the certificate of the CA that signed it, or the server's own certificate when it is self-signed.".to_string(),
        CertificateRefusal::Untrusted => "The server's certificate is self-signed, or signed by a CA OneUptime does not trust, so the request was not sent. Under the step's More fields, paste that CA's certificate in CA certificate, or turn on Allow self-signed certificates.".to_string(),
        CertificateRefusal::Expired => "The server's certificate has expired, so the request was not sent. Renew the certificate on the server, or turn on Allow self-signed certificates under the step's More fields to skip the check.".to_string(),
        CertificateRefusal::NotYetValid => "The server's certificate is not valid yet, so the request was not sent. Check the clocks of the server and of OneUptime, or turn on Allow self-signed certificates under the step's More fields to skip the check.".to_string(),
        CertificateRefusal::ForAnotherHost => format!("The server's certificate is not for {host}, so the request was not sent. Call the server by a name its certificate lists, or turn on Allow self-signed certificates under the step's More fields to skip the check."),
        CertificateRefusal::NotVerified(code) => format!("The server's certificate could not be verified ({code}), so the request was not sent. If you trust this server, turn on Allow self-signed certificates under the step's More fields to skip the check."),
    }
}

impl StepContext<'_> {
    /// The case as JSON for a webhook or a workflow: what is on it, and a link to it
    /// (`getCasePayload`). Its priority and status by the names the project gives them, and by
    /// id beside.
    pub async fn case_payload(&self) -> Result<Value, String> {
        let values = self.values().await?;
        let name_of = |row: Option<&StateRow>| row.map(|row| row.name.clone()).unwrap_or_default();
        let id_text = |id: Option<Uuid>| id.map(|id| id.to_string()).unwrap_or_default();
        let entities: Vec<Value> = self
            .case
            .entities
            .iter()
            .map(|entity| json!({ "type": entity.entity_type, "value": entity.value }))
            .collect();
        Ok(json!({
            "case": {
                "id": self.case.id.to_string(),
                "number": self.case.number,
                "title": self.case.title,
                "description": self.case.description,
                "priority": name_of(values.priority(self.case.priority_id)),
                "priorityId": id_text(self.case.priority_id),
                "status": name_of(values.status(self.case.status_id)),
                "statusId": id_text(self.case.status_id),
                "source": self.case.source,
                "detectionCount": self.case.detection_count,
                "entities": entities,
                "mitreTactics": self.case.mitre_tactics,
                "mitreTechniques": self.case.mitre_techniques,
                "firstDetectedAt": date_value(self.case.first_detected_at),
                "lastDetectedAt": date_value(self.case.last_detected_at),
                "url": self.case_url(),
            },
            "playbook": {
                "name": self.run.playbook_name,
                "runId": self.run.id.to_string(),
                "step": self.number,
            },
            "projectId": self.case.project_id.to_string(),
        }))
    }

    /// Whether a master admin blocked the case's project, which then sends nothing; false when
    /// that cannot be told, as a notification is sent then (`BlockedProjectNotifications`).
    async fn is_project_blocked(&self) -> bool {
        sqlx::query_scalar::<_, Option<bool>>(
            r#"SELECT "isBlocked" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(self.case.project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .unwrap_or(false)
    }

    /// Sends the case to the webhook the step names (`sendWebhook`).
    pub(super) async fn send_webhook(&self) -> Result<Outcome, String> {
        let url = self.step.text("url").to_string();
        let payload = self.case_payload().await?;
        let check = certificate_check(&self.step.config);
        let has_ca_certificate = matches!(check, WebhookCertificateCheck::ByCaCertificate(_));
        let masked_url = mask_webhook_address(&url);
        let could_not = |reason: &str| {
            let reason = reason.trim();
            Outcome::failed(if reason.is_empty() {
                format!("The webhook could not be sent to {masked_url}.")
            } else {
                format!("The webhook could not be sent to {masked_url}: {reason}")
            })
        };
        if self.is_project_blocked().await {
            return Ok(could_not(&not_sent_reason("Webhook")));
        }
        // The receiver by name, as a refused certificate names it, and by name and port, as the
        // step says where it sent the case (`URL.hostname`, `URL.host`).
        let parsed = reqwest::Url::parse(url.trim()).ok();
        let host = parsed
            .as_ref()
            .and_then(|parsed| parsed.host_str().map(str::to_string));
        let host_and_port = parsed.as_ref().and_then(|parsed| {
            let host = parsed.host_str()?;
            Some(match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            })
        });
        let refused_certificate = match &check {
            WebhookCertificateCheck::ByCaCertificate(pem) => ca_certificate_refusal(pem),
            _ => None,
        };
        // The address is checked first, then the certificate the step trusts, as Node did.
        let policy = webhook_ssrf_policy(&self.deps.env);
        let target = allowed_webhook_target(&policy, &SystemResolver, "Webhook URL", &url).await;
        let sent = match (target, refused_certificate) {
            (Err(refused), _) => Err(refused.words),
            (Ok(_), Some(refusal)) => Err(refusal.to_string()),
            (Ok((_, ips)), None) => match self.webhook_secret().await {
                Err(reason) => Err(reason.to_string()),
                Ok(secret) => send_signed_webhook_checked(
                    &policy,
                    &url,
                    ips,
                    Some(&secret),
                    Some(WEBHOOK_EVENT),
                    &payload,
                    WEBHOOK_RETRY_DELAYS,
                    &check,
                )
                .await
                .map_err(|error| error.to_string()),
            },
        };
        let reason = match &sent {
            Err(error) => Some(error.clone()),
            Ok(checked) if checked.delivery.delivered => None,
            Ok(checked) => Some(
                match (checked.certificate_refusal(), checked.delivery.status_code) {
                    (Some(refusal), _) => certificate_refusal_message(
                        refusal.clone(),
                        host.as_deref().unwrap_or(&masked_url),
                        has_ca_certificate,
                    ),
                    (None, Some(code)) if is_retryable_webhook_status(code) => format!(
                        "Webhook endpoint returned status {code} after {} attempts.",
                        checked.delivery.attempts
                    ),
                    (None, Some(code)) => format!("Webhook endpoint returned status {code}."),
                    (None, None) => checked.delivery.error.clone().unwrap_or_default(),
                },
            ),
        };
        self.log_webhook(&url, &payload, sent.as_ref().ok(), reason.as_deref())
            .await;
        if let Some(reason) = reason {
            return Ok(could_not(&mask_webhook_address_in(&reason, &url)));
        }
        let host = host_and_port.unwrap_or_else(|| masked_url.clone());
        Ok(Outcome::succeeded(said(
            &["Sent the case to the webhook at **", "**."],
            &[&host],
        )))
    }

    /// What the step's webhooks are signed with (`X-OneUptime-Signature`), or why the case is
    /// not sent: it never goes out without a signature.
    async fn webhook_secret(&self) -> Result<String, &'static str> {
        let not_read = |error: &dyn std::fmt::Display| {
            tracing::error!(run = %self.run.id, %error, "A webhook's signing secret could not be read");
            "This step's signing secret could not be read, so the request was not sent."
        };
        let playbook: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "securityPlaybookId" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
        )
        .bind(self.run.id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| not_read(&error))?;
        let playbook = playbook.flatten().ok_or(
            "This run's playbook was deleted, and its signing secret with it, so the request was not sent.",
        )?;
        let id = self.step.id.as_str();
        signing_secret(&self.deps.service, WebhookStep { playbook, id })
            .await
            .map_err(|error| not_read(&error))?
            .ok_or("This step's signing secret does not decrypt with this server's encryption key, so the request was not sent. On the playbook, open the step's menu, choose Signing Secret and rotate it.")
    }

    /// Keeps the webhook in the project's webhook log, its address by its scheme and host alone
    /// (`WebhookLog`). Never failing: the step is told what became of the webhook either way.
    async fn log_webhook(
        &self,
        url: &str,
        payload: &Value,
        sent: Option<&CheckedWebhookDelivery>,
        reason: Option<&str>,
    ) {
        let delivery = sent.map(|sent| &sent.delivery);
        let status_code = delivery.and_then(|delivery| delivery.status_code);
        let (status, message) = match reason {
            None => (
                "Success",
                format!(
                    "Webhook delivered successfully (HTTP {}).",
                    status_code.unwrap_or(200)
                ),
            ),
            Some(reason) => ("Error", mask_webhook_address_in(reason, url)),
        };
        let attempts = delivery.map_or(1, |delivery| delivery.attempts.max(1));
        let response_body = delivery
            .and_then(|delivery| delivery.response_body.as_deref())
            .map(|body| truncated_for_webhook_log(body, LOGGED_BODY_LIMIT));
        let log_id = Uuid::new_v4();
        let logged = sqlx::query(
            r#"INSERT INTO "WebhookLog" ("_id", "createdAt", "updatedAt", "version", "projectId",
                   "webhookUrl", "requestBody", "responseStatusCode", "responseBody", "status",
                   "statusMessage", "attempts")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(log_id)
        .bind(self.case.project_id)
        .bind(clip(&mask_webhook_address(url), 500))
        .bind(truncated_for_webhook_log(
            &payload.to_string(),
            LOGGED_BODY_LIMIT,
        ))
        .bind(status_code.map(i32::from))
        .bind(response_body.as_deref())
        .bind(status)
        .bind(clip(&message, LOGGED_STATUS_LIMIT))
        .bind(i32::try_from(attempts).unwrap_or(1))
        .execute(&self.deps.pool)
        .await;
        match logged {
            Ok(_) => (self.deps.service.announce_insert("WebhookLog", &[log_id])).await,
            Err(error) => tracing::error!(
                "SecurityPlaybookActions: a webhook was not kept in the log: {error}"
            ),
        }
    }

    /// Starts the workflow the step names through its own Webhook trigger, inside the cluster:
    /// its secret key is all the trigger asks for, so the request carries the case alone
    /// (`runWorkflow`).
    pub(super) async fn run_workflow(&self) -> Result<Outcome, String> {
        let workflow_id = Uuid::try_parse(self.step.text("workflowId")).ok();
        let row = sqlx::query(
            r#"SELECT "name", "isEnabled", "triggerId", "webhookSecretKey" FROM "Workflow"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(workflow_id)
        .bind(self.case.project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The workflow could not be read: {error}"))?;
        let Some(row) = row else {
            return Ok(Outcome::failed(
                "The workflow this step runs no longer exists.",
            ));
        };
        let text = |column: &str| {
            row.try_get::<Option<String>, _>(column)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let name = text("name");
        if row.try_get::<Option<bool>, _>("isEnabled").ok().flatten() != Some(true) {
            return Ok(Outcome::failed(format!(
                "The workflow \"{name}\" is disabled."
            )));
        }
        let key = Some(text("webhookSecretKey"))
            .filter(|stored| !stored.is_empty())
            .and_then(|stored| self.deps.read_stored_value(&stored))
            .filter(|key| !key.is_empty());
        let key = match key {
            Some(key) if text("triggerId") == WEBHOOK_TRIGGER_ID => key,
            _ => {
                return Ok(Outcome::failed(format!(
                    "The workflow \"{name}\" does not start with a Webhook trigger, which is how a playbook hands it the case."
                )))
            }
        };
        let env = &self.deps.env;
        let host = env
            .get_non_empty("SERVER_APP_HOSTNAME")
            .unwrap_or_else(|| "localhost".to_string());
        let port = env.parse_port("APP_PORT", 80, &mut Vec::new());
        let address = format!("http://{host}:{port}/workflow/trigger/{key}");
        let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| error.to_string())?;
        let answer = client
            .post(&address)
            .json(&self.case_payload().await?)
            .send()
            .await
            .map_err(|error| {
                format!(
                    "The workflow \"{name}\" could not be started: {}",
                    without_key(&error.to_string(), &key)
                )
            })?;
        // Node took any answer as started; a trigger that refused the case started nothing.
        if !answer.status().is_success() {
            let status = answer.status().as_u16();
            let body: Value = answer.json().await.unwrap_or(Value::Null);
            let why = body.get("message").and_then(Value::as_str).map_or_else(
                || format!("the workflow service answered {status}."),
                str::to_string,
            );
            return Ok(Outcome::failed(format!(
                "The workflow \"{name}\" could not be started: {why}"
            )));
        }
        Ok(Outcome::succeeded(said(
            &["Started the workflow **", "**."],
            &[&name],
        )))
    }
}

/// `text` without the workflow's secret key, which an error may quote in its address.
fn without_key(text: &str, key: &str) -> String {
    text.replace(key, "[key]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::testing::TestCa;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    fn config(value: Value) -> serde_json::Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_step_checks_its_receiver_s_certificate_as_its_settings_say() {
        assert_eq!(
            certificate_check(&config(json!({ "url": "https://hooks.example.com" }))),
            WebhookCertificateCheck::AsEveryRequest
        );
        assert_eq!(
            certificate_check(&config(json!({ "caCertificate": "  PEM \n" }))),
            WebhookCertificateCheck::ByCaCertificate("PEM".to_string())
        );
        // Allowing self-signed certificates checks none, whatever CA certificate it holds.
        assert_eq!(
            certificate_check(&config(json!({
                "allowSelfSignedCertificates": true,
                "caCertificate": "PEM",
            }))),
            WebhookCertificateCheck::Skipped
        );
        assert_eq!(
            certificate_check(&config(json!({
                "allowSelfSignedCertificates": "true",
                "caCertificate": " ",
            }))),
            WebhookCertificateCheck::AsEveryRequest
        );
    }

    #[test]
    fn a_ca_certificate_that_is_none_is_refused_before_anything_is_sent() -> TestResult {
        let ca = TestCa::new("Receivers CA")?;
        assert_eq!(ca_certificate_refusal(&ca.pem()), None);
        assert!(ca_certificate_refusal("not a certificate")
            .is_some_and(|why| why.starts_with("This step's CA certificate is not a certificate")));
        assert!(ca_certificate_refusal(
            "-----BEGIN CERTIFICATE-----\nnot base64\n-----END CERTIFICATE-----"
        )
        .is_some_and(|why| why.contains("not a certificate in PEM")));
        assert!(ca_certificate_refusal(&format!(
            "{}\n-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----",
            ca.pem()
        ))
        .is_some_and(|why| why.contains("holds a private key")));
        assert!(
            ca_certificate_refusal(&"x".repeat(CA_CERTIFICATE_MAX_LENGTH + 1))
                .is_some_and(|why| why.contains("longer than 64 KB"))
        );
        Ok(())
    }

    #[test]
    fn a_refused_certificate_says_which_setting_lets_it_through() {
        assert!(certificate_refusal_message(
            CertificateRefusal::Untrusted,
            "hooks.example.com",
            false
        )
        .contains("turn on Allow self-signed certificates"));
        assert!(certificate_refusal_message(
            CertificateRefusal::Untrusted,
            "hooks.example.com",
            true
        )
        .starts_with("The server's certificate is not signed by the step's CA certificate"));
        assert!(certificate_refusal_message(
            CertificateRefusal::ForAnotherHost,
            "hooks.example.com",
            true
        )
        .starts_with("The server's certificate is not for hooks.example.com,"));
    }

    #[test]
    fn a_long_body_is_logged_cut_short_and_marked() {
        assert_eq!(truncated_for_webhook_log("abc", 3), "abc");
        assert_eq!(truncated_for_webhook_log("abcd", 3), "abc…[truncated]");
        assert_eq!(
            without_key("http://h/workflow/trigger/secret-123 failed", "secret-123"),
            "http://h/workflow/trigger/[key] failed"
        );
        assert_eq!(clip("hello", 3), "hel");
    }
}
