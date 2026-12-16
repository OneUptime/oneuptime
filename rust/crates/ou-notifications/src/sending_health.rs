//! Real server and project sending health measurement (`#14455` Finding 2,
//! matching Node's `ServerSendingOutcomes`, `ServerSendingStatus`,
//! `ProjectSendingOutcomes`, `ProjectSendingStatus`, and
//! `ServerCredentialsCheckService`).
//!
//! Never fabricates `"ok"` without actually sending or making a read-only
//! provider verification request, and always merges per-channel entries inside
//! `GlobalConfig.serverSendingHealth` rather than clobbering sibling channels.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;
use crate::messaging_push::non_redirecting_client;
use std::time::Duration;

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();
const MAX_FAILURE_MESSAGE_LEN: usize = 500;

/// Channel key inside `GlobalConfig.serverSendingHealth` (`ServerSendingStatus.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerSendingChannel {
    Email,
    Sms,
    Call,
    Push,
    WhatsApp,
    Telegram,
}

impl ServerSendingChannel {
    /// Exact JSON property key inside `GlobalConfig.serverSendingHealth`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Sms => "sms",
            Self::Call => "call",
            Self::Push => "push",
            Self::WhatsApp => "whatsapp",
            Self::Telegram => "telegram",
        }
    }
}

/// Whose problem a failed send is (`ServerSendingFailureScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerSendingFailureScope {
    /// Server configuration, credentials, or upstream account failure.
    #[default]
    Server,
    /// One recipient address/number/device was rejected while the server is healthy.
    Recipient,
    /// Temporary provider throttling / rate limit.
    Throttled,
}

/// A sending outcome observed by a real server-level transport or callback.
#[derive(Debug, Clone)]
pub struct ServerSendingOutcome {
    pub channel: ServerSendingChannel,
    pub succeeded: bool,
    pub scope: ServerSendingFailureScope,
    pub failure_reason: Option<String>,
    pub error_code: Option<String>,
    pub recipient: Option<String>,
    pub settings_fingerprint: Option<String>,
    pub at: DateTime<Utc>,
}

impl ServerSendingOutcome {
    /// Records a successful send on `channel`.
    pub fn success(channel: ServerSendingChannel) -> Self {
        Self {
            channel,
            succeeded: true,
            scope: ServerSendingFailureScope::Server,
            failure_reason: None,
            error_code: None,
            recipient: None,
            settings_fingerprint: None,
            at: Utc::now(),
        }
    }

    /// Records a server-level failure on `channel`.
    pub fn failure(
        channel: ServerSendingChannel,
        reason: impl Into<String>,
        error_code: Option<String>,
    ) -> Self {
        Self {
            channel,
            succeeded: false,
            scope: ServerSendingFailureScope::Server,
            failure_reason: Some(reason.into()),
            error_code,
            recipient: None,
            settings_fingerprint: None,
            at: Utc::now(),
        }
    }

    /// Records a single-recipient refusal (e.g., bounce or invalid number) that
    /// does not mark the whole server channel as failing.
    pub fn recipient_refusal(
        channel: ServerSendingChannel,
        recipient: impl Into<String>,
        reason: impl Into<String>,
        error_code: Option<String>,
    ) -> Self {
        Self {
            channel,
            succeeded: false,
            scope: ServerSendingFailureScope::Recipient,
            failure_reason: Some(reason.into()),
            error_code,
            recipient: Some(recipient.into()),
            settings_fingerprint: None,
            at: Utc::now(),
        }
    }
}

/// Applies `outcome` into an existing `GlobalConfig.serverSendingHealth` JSON object,
/// preserving all unrelated channels and fields.
pub fn merge_server_sending_health(
    existing: Option<Value>,
    outcome: &ServerSendingOutcome,
) -> Value {
    let mut root = match existing {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let key = outcome.channel.key().to_owned();
    let mut entry = match root.remove(&key) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };

    let now_iso = outcome.at.to_rfc3339();
    if let Some(fp) = outcome
        .settings_fingerprint
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        entry.insert(
            "settingsFingerprint".to_owned(),
            Value::String(fp.to_owned()),
        );
    }

    if outcome.succeeded {
        entry.insert("status".to_owned(), Value::String("working".to_owned()));
        entry.insert("lastWorkedAt".to_owned(), Value::String(now_iso.clone()));
        entry.insert("lastSucceededAt".to_owned(), Value::String(now_iso));
        entry.remove("failingSince");
        entry.remove("lastFailure");
        entry.remove("errorCode");
        if let Some(recipient) = outcome.recipient.as_deref().filter(|s| !s.is_empty()) {
            if entry
                .get("recipientRefusal")
                .and_then(|v| v.get("recipient"))
                .and_then(Value::as_str)
                .is_some_and(|prev| prev.eq_ignore_ascii_case(recipient))
            {
                entry.remove("recipientRefusal");
            }
        }
    } else {
        let reason = outcome
            .failure_reason
            .as_deref()
            .map(|r| clip_text(r.trim(), MAX_FAILURE_MESSAGE_LEN))
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| "Notification send failed.".to_owned());
        match outcome.scope {
            ServerSendingFailureScope::Server => {
                entry.insert("status".to_owned(), Value::String("failing".to_owned()));
                if !entry
                    .get("failingSince")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    entry.insert("failingSince".to_owned(), Value::String(now_iso.clone()));
                }
                entry.insert("lastFailure".to_owned(), Value::String(reason));
                entry.insert("lastFailedAt".to_owned(), Value::String(now_iso));
                if let Some(code) = outcome.error_code.as_deref().filter(|s| !s.is_empty()) {
                    entry.insert("errorCode".to_owned(), Value::String(code.to_owned()));
                }
            }
            ServerSendingFailureScope::Recipient => {
                if let Some(recipient) = outcome.recipient.as_deref().filter(|s| !s.is_empty()) {
                    entry.insert(
                        "recipientRefusal".to_owned(),
                        json!({
                            "recipient": clip_text(recipient, 320),
                            "reason": reason,
                            "at": now_iso,
                        }),
                    );
                }
            }
            ServerSendingFailureScope::Throttled => {
                entry.insert("lastThrottledAt".to_owned(), Value::String(now_iso));
                entry.insert("lastThrottleReason".to_owned(), Value::String(reason));
            }
        }
    }

    root.insert(key, Value::Object(entry));
    Value::Object(root)
}

/// Persists a real server sending outcome into `GlobalConfig.serverSendingHealth`
/// using a row-level lock (`SELECT ... FOR UPDATE` inside a transaction) so concurrent
/// channel sends never overwrite each other.
pub async fn record_server_sending_outcome(
    pool: &PgPool,
    outcome: &ServerSendingOutcome,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let existing: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "serverSendingHealth"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           FOR UPDATE"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(existing_val) = existing else {
        tx.rollback().await?;
        return Ok(());
    };

    let merged = merge_server_sending_health(existing_val, outcome);
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverSendingHealth" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(&merged)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Which project-owned sender table a project sending outcome belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSenderType {
    /// `ProjectSMTPConfig`
    SmtpConfig,
    /// `ProjectCallSMSConfig`
    CallSmsConfig,
}

impl ProjectSenderType {
    const fn table_name(self) -> &'static str {
        match self {
            Self::SmtpConfig => "ProjectSMTPConfig",
            Self::CallSmsConfig => "ProjectCallSMSConfig",
        }
    }
}

/// Part of a project sender (`"email"`, `"sms"`, or `"call"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSendingPart {
    Email,
    Sms,
    Call,
}

impl ProjectSendingPart {
    const fn key(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Sms => "sms",
            Self::Call => "call",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Email => "Email",
            Self::Sms => "SMS",
            Self::Call => "Call",
        }
    }
}

/// One send outcome for a project's own SMTP or Call/SMS configuration.
#[derive(Debug, Clone)]
pub struct ProjectSendingOutcome {
    pub project_id: Uuid,
    pub sender_type: ProjectSenderType,
    pub sender_id: Uuid,
    pub part: ProjectSendingPart,
    pub succeeded: bool,
    pub failure_reason: Option<String>,
    pub error_code: Option<String>,
    pub at: DateTime<Utc>,
}

/// Merges a project sending outcome into `sendingHealth`, updating both the per-part
/// entry (`email`/`sms`/`call`) and top-level `status`/`failingSince`/`lastFailure`
/// so both Node and Rust readers agree.
pub fn merge_project_sending_health(
    existing: Option<Value>,
    outcome: &ProjectSendingOutcome,
) -> Value {
    let mut root = match existing {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let part_key = outcome.part.key().to_owned();
    let mut part_entry = match root.remove(&part_key) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };

    let now_iso = outcome.at.to_rfc3339();
    if outcome.succeeded {
        part_entry.insert("status".to_owned(), Value::String("working".to_owned()));
        part_entry.insert("lastWorkedAt".to_owned(), Value::String(now_iso.clone()));
        part_entry.insert("lastSucceededAt".to_owned(), Value::String(now_iso.clone()));
        part_entry.remove("failingSince");
        part_entry.remove("lastFailure");
        part_entry.remove("errorCode");
    } else {
        let reason = outcome
            .failure_reason
            .as_deref()
            .map(|r| clip_text(r.trim(), MAX_FAILURE_MESSAGE_LEN))
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| "Provider refused the message.".to_owned());
        part_entry.insert("status".to_owned(), Value::String("failing".to_owned()));
        if !part_entry
            .get("failingSince")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            part_entry.insert("failingSince".to_owned(), Value::String(now_iso.clone()));
        }
        part_entry.insert("lastFailure".to_owned(), Value::String(reason));
        part_entry.insert("lastFailedAt".to_owned(), Value::String(now_iso.clone()));
        if let Some(code) = outcome.error_code.as_deref().filter(|s| !s.is_empty()) {
            part_entry.insert("errorCode".to_owned(), Value::String(code.to_owned()));
        }
    }
    root.insert(part_key, Value::Object(part_entry));

    // Recompute aggregate top-level health across recorded parts.
    let mut earliest_failing: Option<String> = None;
    let mut last_failure: Option<String> = None;
    let mut last_error_code: Option<String> = None;
    let mut any_working = false;

    for key in ["email", "sms", "call"] {
        if let Some(obj) = root.get(key).and_then(Value::as_object) {
            if let Some(fs) = obj.get("failingSince").and_then(Value::as_str) {
                if earliest_failing.as_deref().is_none_or(|cur| fs < cur) {
                    earliest_failing = Some(fs.to_owned());
                }
                if let Some(lf) = obj.get("lastFailure").and_then(Value::as_str) {
                    last_failure = Some(lf.to_owned());
                }
                if let Some(ec) = obj.get("errorCode").and_then(Value::as_str) {
                    last_error_code = Some(ec.to_owned());
                }
            } else if obj.get("lastWorkedAt").and_then(Value::as_str).is_some() {
                any_working = true;
            }
        }
    }

    if let Some(failing_since) = earliest_failing {
        root.insert("status".to_owned(), Value::String("failing".to_owned()));
        root.insert("failingSince".to_owned(), Value::String(failing_since));
        if let Some(lf) = last_failure {
            root.insert("lastFailure".to_owned(), Value::String(lf));
        }
        if let Some(ec) = last_error_code {
            root.insert("errorCode".to_owned(), Value::String(ec));
        }
    } else if any_working {
        root.insert("status".to_owned(), Value::String("working".to_owned()));
        root.insert("lastWorkedAt".to_owned(), Value::String(now_iso.clone()));
        root.insert("lastSucceededAt".to_owned(), Value::String(now_iso));
        root.remove("failingSince");
        root.remove("lastFailure");
        root.remove("errorCode");
    }

    Value::Object(root)
}

/// Records a real sending outcome on a project's own SMTP or Call/SMS config.
///
/// - On success: clears `failingSince` for that part and rearms `failingNoticeSentToOwners = FALSE`
///   when no parts remain failing.
/// - On failure: records `failingSince` / `lastFailure`, and atomically claims
///   `failingNoticeSentToOwners = TRUE` (once per failing stretch) to email project owners
///   when `mail_service` is supplied.
pub async fn record_project_sending_outcome(
    pool: &PgPool,
    outcome: &ProjectSendingOutcome,
    mail_service: Option<&Arc<MailService>>,
) -> Result<(), sqlx::Error> {
    let table = outcome.sender_type.table_name();
    let mut tx = pool.begin().await?;
    let select_sql = format!(
        r#"SELECT "name", "sendingHealth", COALESCE("failingNoticeSentToOwners", FALSE) AS "noticeSent"
           FROM "{table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           FOR UPDATE"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
        .bind(outcome.sender_id)
        .bind(outcome.project_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(());
    };

    let config_name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Custom configuration".to_owned());
    let existing: Option<Value> = row.try_get("sendingHealth").ok().flatten();
    let notice_already_sent: bool = row.try_get("noticeSent").unwrap_or(false);
    let merged = merge_project_sending_health(existing, outcome);
    let now_failing = merged
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| s == "failing");

    let should_send_owner_notice = !outcome.succeeded && now_failing && !notice_already_sent;
    let rearm_notice = outcome.succeeded && !now_failing && notice_already_sent;

    let update_sql = if should_send_owner_notice {
        format!(
            r#"UPDATE "{table}"
               SET "sendingHealth" = $2,
                   "failingNoticeSentToOwners" = TRUE
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )
    } else if rearm_notice {
        format!(
            r#"UPDATE "{table}"
               SET "sendingHealth" = $2,
                   "failingNoticeSentToOwners" = FALSE
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )
    } else {
        format!(
            r#"UPDATE "{table}"
               SET "sendingHealth" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )
    };
    sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
        .bind(outcome.sender_id)
        .bind(&merged)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    if should_send_owner_notice {
        if let Some(mail) = mail_service {
            let reason = outcome
                .failure_reason
                .as_deref()
                .unwrap_or("The provider rejected recent messages.");
            let _ = notify_project_owners_of_failing_sender(
                pool,
                mail,
                outcome.project_id,
                &config_name,
                outcome.part,
                reason,
            )
            .await;
        }
    }

    Ok(())
}

/// Sends a one-time alert email to accepted `ProjectOwner` users when a project's
/// own SMTP or Call/SMS provider starts failing.
async fn notify_project_owners_of_failing_sender(
    pool: &PgPool,
    mail: &Arc<MailService>,
    project_id: Uuid,
    config_name: &str,
    part: ProjectSendingPart,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let project_name: String = sqlx::query_scalar(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    .unwrap_or_else(|| "your project".to_owned());

    let owner_emails: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT u."email"
           FROM "TeamPermission" tp
           INNER JOIN "TeamMember" tm
             ON tm."teamId" = tp."teamId"
            AND tm."projectId" = tp."projectId"
            AND tm."hasAcceptedInvitation" = TRUE
            AND tm."deletedAt" IS NULL
           INNER JOIN "User" u
             ON u."_id" = tm."userId"
            AND u."deletedAt" IS NULL
            AND u."email" IS NOT NULL
           WHERE tp."projectId" = $1
             AND tp."permission" = 'ProjectOwner'
             AND COALESCE(tp."isBlockPermission", FALSE) = FALSE
             AND tp."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let subject = format!(
        "ACTION REQUIRED: {} sending is failing for {} ({})",
        part.label(),
        project_name,
        config_name
    );
    let body = format!(
        "Your project's custom {} configuration ({config_name}) for {project_name} failed to deliver a notification.\n\nReason: {}",
        part.label(),
        clip_text(reason, MAX_FAILURE_MESSAGE_LEN)
    );

    for email in owner_emails {
        let mut vars = Map::new();
        vars.insert("subject".to_owned(), Value::String(subject.clone()));
        vars.insert("message".to_owned(), Value::String(body.clone()));
        let outgoing = OutgoingEmail {
            to_email: email,
            envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_owned()),
                vars,
                body: None,
                language: None,
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: Some(project_id.to_string()),
            ..EmailSendOptions::default()
        };
        if let Err(err) = mail.send(&outgoing, &options).await {
            tracing::warn!(
                project_id = %project_id,
                error = %err,
                "Failed to email project owner about failing custom sender"
            );
        }
    }
    Ok(())
}

/// Real read-only credential verification check result for a single channel
/// (`ServerCredentialsCheckService.ts`, `#14455` Finding 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialsCheckOutcome {
    pub channel: ServerSendingChannel,
    pub ok: bool,
    pub detail: String,
    pub checked_at: DateTime<Utc>,
}

/// Performs real read-only HTTP credential checks (Twilio Account lookup, Telegram `getMe`,
/// Meta WhatsApp phone-number lookup) and merges the genuine results into
/// `GlobalConfig.serverSendingHealth` without fabricating `"ok"` or erasing other channels.
#[allow(clippy::too_many_arguments)]
pub async fn run_real_server_credentials_checks(
    pool: &PgPool,
    twilio: Option<(&str, &str, Option<&str>)>,
    telegram_bot_token: Option<&str>,
    telegram_api_base: Option<&str>,
    whatsapp: Option<(&str, &str, Option<&str>)>,
) -> Vec<CredentialsCheckOutcome> {
    let client = non_redirecting_client(Duration::from_secs(10));
    let mut results = Vec::new();
    let now = Utc::now();

    if let Some((sid, auth_token, base_override)) = twilio {
        if !sid.trim().is_empty() && !auth_token.trim().is_empty() {
            let base = base_override
                .unwrap_or("https://api.twilio.com")
                .trim_end_matches('/');
            let url = format!("{base}/2010-04-01/Accounts/{}.json", sid.trim());
            let (ok, detail, code) = match client
                .get(&url)
                .basic_auth(sid.trim(), Some(auth_token.trim()))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    (true, "Twilio credentials verified.".to_owned(), None)
                }
                Ok(resp) => {
                    let st = resp.status().as_u16();
                    let body = resp.text().await.unwrap_or_default();
                    (
                        false,
                        format!(
                            "Twilio rejected credentials (HTTP {st}): {}",
                            clip_text(&body, 200)
                        ),
                        Some(st.to_string()),
                    )
                }
                Err(err) => (false, format!("Could not reach Twilio: {err}"), None),
            };
            for ch in [ServerSendingChannel::Sms, ServerSendingChannel::Call] {
                let outcome = if ok {
                    ServerSendingOutcome::success(ch)
                } else {
                    ServerSendingOutcome::failure(ch, detail.clone(), code.clone())
                };
                let _ = record_server_sending_outcome(pool, &outcome).await;
                results.push(CredentialsCheckOutcome {
                    channel: ch,
                    ok,
                    detail: detail.clone(),
                    checked_at: now,
                });
            }
        }
    }

    if let Some(bot_token) = telegram_bot_token.map(str::trim).filter(|s| !s.is_empty()) {
        let base = telegram_api_base
            .unwrap_or("https://api.telegram.org")
            .trim_end_matches('/');
        let url = format!("{base}/bot{bot_token}/getMe");
        let (ok, detail, code) = match client.get(&url).send().await {
            Ok(resp) => {
                let st = resp.status().as_u16();
                let body = resp.text().await.unwrap_or_default();
                let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                if (200..300).contains(&st) && parsed.get("ok") == Some(&Value::Bool(true)) {
                    (true, "Telegram bot credentials verified.".to_owned(), None)
                } else {
                    let desc = parsed
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("Telegram rejected bot token.");
                    (false, desc.to_owned(), Some(st.to_string()))
                }
            }
            Err(err) => (
                false,
                format!(
                    "Could not reach Telegram: {}",
                    crate::messaging_push::scrub_telegram_bot_token(&err.to_string(), bot_token)
                ),
                None,
            ),
        };
        let outcome = if ok {
            ServerSendingOutcome::success(ServerSendingChannel::Telegram)
        } else {
            ServerSendingOutcome::failure(ServerSendingChannel::Telegram, detail.clone(), code)
        };
        let _ = record_server_sending_outcome(pool, &outcome).await;
        results.push(CredentialsCheckOutcome {
            channel: ServerSendingChannel::Telegram,
            ok,
            detail,
            checked_at: now,
        });
    }

    if let Some((access_token, phone_number_id, base_override)) = whatsapp {
        if !access_token.trim().is_empty() && !phone_number_id.trim().is_empty() {
            let base = base_override
                .unwrap_or("https://graph.facebook.com")
                .trim_end_matches('/');
            let url = format!(
                "{base}/{}/{}",
                crate::messaging_push::WHATSAPP_GRAPH_API_VERSION,
                phone_number_id.trim()
            );
            let (ok, detail, code) = match client
                .get(&url)
                .bearer_auth(access_token.trim())
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    (true, "Meta WhatsApp credentials verified.".to_owned(), None)
                }
                Ok(resp) => {
                    let st = resp.status().as_u16();
                    let body = resp.text().await.unwrap_or_default();
                    (
                        false,
                        format!(
                            "Meta WhatsApp rejected credentials (HTTP {st}): {}",
                            clip_text(&body, 200)
                        ),
                        Some(st.to_string()),
                    )
                }
                Err(err) => (false, format!("Could not reach Meta WhatsApp: {err}"), None),
            };
            let outcome = if ok {
                ServerSendingOutcome::success(ServerSendingChannel::WhatsApp)
            } else {
                ServerSendingOutcome::failure(ServerSendingChannel::WhatsApp, detail.clone(), code)
            };
            let _ = record_server_sending_outcome(pool, &outcome).await;
            results.push(CredentialsCheckOutcome {
                channel: ServerSendingChannel::WhatsApp,
                ok,
                detail,
                checked_at: now,
            });
        }
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_server_sending_health_preserves_other_channels_and_transitions_cleanly() {
        let first = merge_server_sending_health(
            None,
            &ServerSendingOutcome::success(ServerSendingChannel::Email),
        );
        assert_eq!(first["email"]["status"], "working");
        assert!(first["email"]["lastWorkedAt"].is_string());
        assert!(first["email"]["lastSucceededAt"].is_string());

        // SMS failure does not clobber email working state.
        let second = merge_server_sending_health(
            Some(first),
            &ServerSendingOutcome::failure(
                ServerSendingChannel::Sms,
                "Twilio auth token invalid",
                Some("20003".to_owned()),
            ),
        );
        assert_eq!(second["email"]["status"], "working");
        assert_eq!(second["sms"]["status"], "failing");
        assert!(second["sms"]["failingSince"].is_string());
        assert_eq!(second["sms"]["lastFailure"], "Twilio auth token invalid");
        assert_eq!(second["sms"]["errorCode"], "20003");

        // Recipient refusal on email does not flip email to failing.
        let third = merge_server_sending_health(
            Some(second),
            &ServerSendingOutcome::recipient_refusal(
                ServerSendingChannel::Email,
                "bounced@example.com",
                "550 User unknown",
                Some("550".to_owned()),
            ),
        );
        assert_eq!(third["email"]["status"], "working");
        assert_eq!(
            third["email"]["recipientRefusal"]["recipient"],
            "bounced@example.com"
        );

        // SMS recovery clears failingSince and lastFailure.
        let fourth = merge_server_sending_health(
            Some(third),
            &ServerSendingOutcome::success(ServerSendingChannel::Sms),
        );
        assert_eq!(fourth["sms"]["status"], "working");
        assert!(fourth["sms"].get("failingSince").is_none());
        assert!(fourth["sms"].get("lastFailure").is_none());
    }

    #[test]
    fn merge_project_sending_health_tracks_sms_and_call_parts_independently() {
        let project_id = Uuid::new_v4();
        let sender_id = Uuid::new_v4();
        let failed_sms = merge_project_sending_health(
            None,
            &ProjectSendingOutcome {
                project_id,
                sender_type: ProjectSenderType::CallSmsConfig,
                sender_id,
                part: ProjectSendingPart::Sms,
                succeeded: false,
                failure_reason: Some("Bad credentials".to_owned()),
                error_code: Some("20003".to_owned()),
                at: Utc::now(),
            },
        );
        assert_eq!(failed_sms["status"], "failing");
        assert_eq!(failed_sms["sms"]["status"], "failing");

        let recovered_sms = merge_project_sending_health(
            Some(failed_sms),
            &ProjectSendingOutcome {
                project_id,
                sender_type: ProjectSenderType::CallSmsConfig,
                sender_id,
                part: ProjectSendingPart::Sms,
                succeeded: true,
                failure_reason: None,
                error_code: None,
                at: Utc::now(),
            },
        );
        assert_eq!(recovered_sms["status"], "working");
        assert!(recovered_sms.get("failingSince").is_none());
    }
}
