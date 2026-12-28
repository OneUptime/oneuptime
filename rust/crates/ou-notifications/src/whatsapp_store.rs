//! Persistent WhatsApp delivery status tracking backed by Node's `"WhatsAppLog"` table
//! in PostgreSQL (`PgWhatsAppStatusStore`), plus an in-memory implementation
//! (`InMemoryWhatsAppStatusStore`) for unit tests.

#[cfg(any(test, feature = "testkit"))]
use std::collections::HashMap;
use std::fmt;
#[cfg(any(test, feature = "testkit"))]
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
#[cfg(any(test, feature = "testkit"))]
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use thiserror::Error;
use uuid::Uuid;

use crate::messaging_push::{can_transition_whatsapp_status, WhatsAppDeliveryStatus};

/// Maximum length of `"WhatsAppLog"."statusMessage"` (Node's `MAX_STATUS_MESSAGE_LENGTH`).
pub const MAX_WHATSAPP_STATUS_MESSAGE_LENGTH: usize = 500;

/// Maximum CAS retry attempts when updating a `"WhatsAppLog"` row's delivery status
/// (`MAX_STATUS_WRITE_ATTEMPTS` in Node's `API/WhatsApp.ts`).
pub const MAX_WHATSAPP_STATUS_WRITE_ATTEMPTS: usize = 3;

/// Errors returned by a [`WhatsAppStatusStore`].
#[derive(Debug, Error)]
pub enum WhatsAppStatusStoreError {
    /// Underlying PostgreSQL query or connection failure.
    #[error("whatsapp status store database error: {0}")]
    Database(#[from] sqlx::Error),
}

/// What a status that moved a message's log moved it from, and whose message it
/// is: what OneUptime Health > Delivery counts its final status by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WhatsAppStatusMoved {
    /// The status it had before; `None` for one no webhook writes (`Queued`, `Success`).
    pub from: Option<WhatsAppDeliveryStatus>,
    /// The project it was sent for.
    pub project_id: Option<Uuid>,
    /// The notification of the on-call page it was sent for.
    pub page: Option<Uuid>,
    /// When its log was written, as Meta took it: how long its final status took.
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Outcome of attempting to transition a WhatsApp message's delivery status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhatsAppStatusTransition {
    /// The message record was found and atomically advanced to the new status.
    Updated(WhatsAppStatusMoved),
    /// The log says this already: the report came again.
    Repeated {
        /// The notification of the on-call page it was sent for.
        page: Option<Uuid>,
    },
    /// The log says more than this, or kept changing under each try.
    Stale,
    /// No record exists for the given Meta WhatsApp message ID.
    NotFound,
}

/// Pluggable store for WhatsApp message delivery statuses.
#[async_trait]
pub trait WhatsAppStatusStore: Send + Sync + fmt::Debug {
    /// Reads the current delivery status of `message_id`, if tracked.
    async fn get_status(
        &self,
        message_id: &str,
    ) -> Result<Option<WhatsAppDeliveryStatus>, WhatsAppStatusStoreError>;

    /// Monotonically transitions `message_id` to `next` if permitted by
    /// [`can_transition_whatsapp_status`], optionally saving a human-readable `status_message`.
    async fn transition_status(
        &self,
        message_id: &str,
        next: WhatsAppDeliveryStatus,
        status_message: Option<&str>,
    ) -> Result<WhatsAppStatusTransition, WhatsAppStatusStoreError>;

    /// Whether a message went to Meta in the last five minutes whose log does not say yet what
    /// Meta calls it (Node's `isSendOnItsWay`).
    async fn has_send_on_its_way(&self) -> Result<bool, WhatsAppStatusStoreError>;
}

/// Maps a [`WhatsAppDeliveryStatus`] to the TitleCase value stored in Node's `"WhatsAppLog"` table.
pub const fn whatsapp_status_db_value(status: WhatsAppDeliveryStatus) -> &'static str {
    match status {
        WhatsAppDeliveryStatus::Sent => "Sent",
        WhatsAppDeliveryStatus::Delivered => "Delivered",
        WhatsAppDeliveryStatus::Read => "Read",
        WhatsAppDeliveryStatus::Failed => "Failed",
    }
}

/// Parses a `"WhatsAppLog"."status"` column value into a [`WhatsAppDeliveryStatus`].
///
/// Pre-delivery or non-webhook states such as `"Queued"`, `"Success"`, or `"Unknown"` return
/// `None`, allowing any valid Meta webhook status to advance them.
pub fn parse_whatsapp_db_status(raw: &str) -> Option<WhatsAppDeliveryStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sent" => Some(WhatsAppDeliveryStatus::Sent),
        "delivered" => Some(WhatsAppDeliveryStatus::Delivered),
        "read" => Some(WhatsAppDeliveryStatus::Read),
        "failed" => Some(WhatsAppDeliveryStatus::Failed),
        _ => None,
    }
}

/// Formats a Meta webhook status object into Node's `"WhatsAppLog"."statusMessage"` summary
/// (up to [`MAX_WHATSAPP_STATUS_MESSAGE_LENGTH`] characters).
pub fn build_whatsapp_status_message(payload: &Value) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();

    if let Some(raw_status) = payload.get("status").and_then(value_as_non_empty_string) {
        parts.push(format!("Status: {raw_status}"));
    }

    if let Some(ts) = payload.get("timestamp").and_then(value_as_non_empty_string) {
        if let Ok(secs) = ts.parse::<i64>() {
            if let Some(dt) = DateTime::<Utc>::from_timestamp(secs, 0) {
                parts.push(format!("Timestamp: {}", dt.to_rfc3339()));
            } else {
                parts.push(format!("Timestamp: {ts}"));
            }
        } else {
            parts.push(format!("Timestamp: {ts}"));
        }
    }

    if let Some(conversation) = payload.get("conversation").and_then(Value::as_object) {
        if let Some(id) = conversation.get("id").and_then(value_as_non_empty_string) {
            parts.push(format!("Conversation: {id}"));
        }
        if let Some(origin_type) = conversation
            .get("origin")
            .and_then(|o| o.get("type"))
            .and_then(value_as_non_empty_string)
        {
            parts.push(format!("Origin: {origin_type}"));
        }
    }

    if let Some(errors) = payload.get("errors").and_then(Value::as_array) {
        if let Some(first) = errors.first().and_then(Value::as_object) {
            let mut err_parts: Vec<String> = Vec::new();
            if let Some(title) = first.get("title").and_then(value_as_non_empty_string) {
                err_parts.push(title);
            }
            if let Some(code) = first.get("code").and_then(value_as_non_empty_string) {
                err_parts.push(format!("code={code}"));
            }
            if let Some(detail) = first.get("detail").and_then(value_as_non_empty_string) {
                err_parts.push(detail);
            }
            if !err_parts.is_empty() {
                parts.push(format!("Error: {}", err_parts.join(" - ")));
            }
        }
    }

    if parts.is_empty() {
        return None;
    }

    let message = parts.join(" | ");
    Some(truncate_status_message(&message))
}

/// What a page says of its WhatsApp message `message_id` once Meta reports that it arrived, was
/// read or, in Meta's words, could not be delivered: "Delivery status: Failed. Message ID: wamid.1.
/// Provider error: Message undeliverable (code 131026)."
pub(crate) fn whatsapp_page_line(
    message_id: &str,
    status: WhatsAppDeliveryStatus,
    report: &Value,
) -> String {
    let status_name = whatsapp_status_db_value(status);
    let mut line = format!("Delivery status: {status_name}. Message ID: {message_id}.");
    if status == WhatsAppDeliveryStatus::Failed {
        if let Some(why) = why_undelivered(report) {
            line.push_str(&format!(" Provider error: {why}."));
        }
    }
    line
}

/// Meta's words for a message that it could not deliver: "Message undeliverable (code 131026)".
fn why_undelivered(report: &Value) -> Option<String> {
    let error = report.pointer("/errors/0")?;
    let said = |place: &str| {
        let words = value_as_non_empty_string(error.pointer(place)?)?;
        let words = words.trim();
        let words = words.strip_suffix('.').unwrap_or(words).trim_end();
        (!words.is_empty()).then(|| words.to_owned())
    };
    let title = said("/title").or_else(|| said("/message"));
    let details = said("/error_data/details").or_else(|| said("/detail"));
    // The details often say the title again.
    let details = details.filter(|details| {
        !title
            .as_ref()
            .is_some_and(|title| title.to_lowercase() == details.to_lowercase())
    });
    let named = match (title, said("/code")) {
        (Some(title), Some(code)) => Some(format!("{title} (code {code})")),
        (title, code) => title.or_else(|| code.map(|code| format!("code {code}"))),
    };
    let words: Vec<String> = named.into_iter().chain(details).collect();
    (!words.is_empty()).then(|| words.join(": "))
}

fn value_as_non_empty_string(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn truncate_status_message(message: &str) -> String {
    if message.chars().count() <= MAX_WHATSAPP_STATUS_MESSAGE_LENGTH {
        return message.to_owned();
    }
    let prefix: String = message
        .chars()
        .take(MAX_WHATSAPP_STATUS_MESSAGE_LENGTH - 3)
        .collect();
    format!("{prefix}...")
}

/// In-memory [`WhatsAppStatusStore`] for unit tests and single-process fixtures.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryWhatsAppStatusStore {
    statuses: Mutex<HashMap<String, WhatsAppDeliveryStatus>>,
    has_send_on_its_way: AtomicBool,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryWhatsAppStatusStore {
    /// Creates an empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an in-memory store pre-populated with `(message_id, status)` pairs.
    pub fn with_statuses<'a>(
        entries: impl IntoIterator<Item = (&'a str, WhatsAppDeliveryStatus)>,
    ) -> Self {
        let map = entries
            .into_iter()
            .map(|(id, status)| (id.to_owned(), status))
            .collect();
        Self {
            statuses: Mutex::new(map),
            ..Self::default()
        }
    }

    /// Has a message on its way to Meta, which did not say yet what it calls it.
    pub fn send_one(&self) {
        self.has_send_on_its_way.store(true, Ordering::Relaxed);
    }

    /// Directly inserts or replaces a message's status (convenience for tests).
    pub fn insert(&self, message_id: impl Into<String>, status: WhatsAppDeliveryStatus) {
        self.statuses.lock().insert(message_id.into(), status);
    }

    /// Reads the current status synchronously (convenience for tests).
    pub fn get(&self, message_id: &str) -> Option<WhatsAppDeliveryStatus> {
        self.statuses.lock().get(message_id).copied()
    }

    /// Clones the full map of tracked statuses (convenience for tests).
    pub fn snapshot(&self) -> HashMap<String, WhatsAppDeliveryStatus> {
        self.statuses.lock().clone()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl WhatsAppStatusStore for InMemoryWhatsAppStatusStore {
    async fn get_status(
        &self,
        message_id: &str,
    ) -> Result<Option<WhatsAppDeliveryStatus>, WhatsAppStatusStoreError> {
        Ok(self.statuses.lock().get(message_id).copied())
    }

    async fn transition_status(
        &self,
        message_id: &str,
        next: WhatsAppDeliveryStatus,
        _status_message: Option<&str>,
    ) -> Result<WhatsAppStatusTransition, WhatsAppStatusStoreError> {
        let mut guard = self.statuses.lock();
        let Some(&current) = guard.get(message_id) else {
            return Ok(WhatsAppStatusTransition::NotFound);
        };
        if current == next {
            return Ok(WhatsAppStatusTransition::Repeated { page: None });
        }
        if can_transition_whatsapp_status(Some(current), next) {
            guard.insert(message_id.to_owned(), next);
            Ok(WhatsAppStatusTransition::Updated(WhatsAppStatusMoved {
                from: Some(current),
                ..WhatsAppStatusMoved::default()
            }))
        } else {
            Ok(WhatsAppStatusTransition::Stale)
        }
    }

    async fn has_send_on_its_way(&self) -> Result<bool, WhatsAppStatusStoreError> {
        Ok(self.has_send_on_its_way.load(Ordering::Relaxed))
    }
}

/// PostgreSQL-backed [`WhatsAppStatusStore`] over Node's `"WhatsAppLog"` table.
///
/// Uses atomic compare-and-set updates keyed on the previously observed `status` column
/// (matching Node's `WhatsAppLogService.compareAndSetColumnsByIdWithoutHooks`) so concurrent
/// or out-of-order Meta webhook deliveries never downgrade a terminal status.
#[derive(Debug, Clone)]
pub struct PgWhatsAppStatusStore {
    pool: PgPool,
}

impl PgWhatsAppStatusStore {
    /// Creates a PostgreSQL WhatsApp status store backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Returns the underlying PostgreSQL connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

#[async_trait]
impl WhatsAppStatusStore for PgWhatsAppStatusStore {
    async fn get_status(
        &self,
        message_id: &str,
    ) -> Result<Option<WhatsAppDeliveryStatus>, WhatsAppStatusStoreError> {
        let row: Option<(String,)> = sqlx::query_as(
            r#"
            SELECT status
            FROM "WhatsAppLog"
            WHERE "whatsAppMessageId" = $1
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.and_then(|(status,)| parse_whatsapp_db_status(&status)))
    }

    async fn transition_status(
        &self,
        message_id: &str,
        next: WhatsAppDeliveryStatus,
        status_message: Option<&str>,
    ) -> Result<WhatsAppStatusTransition, WhatsAppStatusStoreError> {
        let next_db = whatsapp_status_db_value(next);
        let truncated_message = status_message.map(truncate_status_message);

        for _ in 0..MAX_WHATSAPP_STATUS_WRITE_ATTEMPTS {
            let row: Option<(
                Uuid,
                String,
                Option<Uuid>,
                Option<Uuid>,
                Option<chrono::DateTime<chrono::Utc>>,
            )> = sqlx::query_as(
                r#"
                SELECT _id, status, "projectId", "userOnCallLogTimelineId", "createdAt"
                FROM "WhatsAppLog"
                WHERE "whatsAppMessageId" = $1
                  AND "deletedAt" IS NULL
                ORDER BY "createdAt" DESC
                LIMIT 1
                "#,
            )
            .bind(message_id)
            .fetch_optional(&self.pool)
            .await?;

            let Some((log_id, current_raw, project_id, page, created_at)) = row else {
                return Ok(WhatsAppStatusTransition::NotFound);
            };

            let current_parsed = parse_whatsapp_db_status(&current_raw);
            if current_parsed == Some(next) {
                return Ok(WhatsAppStatusTransition::Repeated { page });
            }
            if !can_transition_whatsapp_status(current_parsed, next) {
                return Ok(WhatsAppStatusTransition::Stale);
            }

            let updated = sqlx::query(
                r#"
                UPDATE "WhatsAppLog"
                SET status = $2,
                    "statusMessage" = COALESCE($3, "statusMessage"),
                    "updatedAt" = NOW()
                WHERE _id = $1
                  AND status = $4
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(log_id)
            .bind(next_db)
            .bind(truncated_message.as_deref())
            .bind(&current_raw)
            .execute(&self.pool)
            .await?;

            if updated.rows_affected() > 0 {
                return Ok(WhatsAppStatusTransition::Updated(WhatsAppStatusMoved {
                    from: current_parsed,
                    project_id,
                    page,
                    created_at,
                }));
            }
        }

        Ok(WhatsAppStatusTransition::Stale)
    }

    async fn has_send_on_its_way(&self) -> Result<bool, WhatsAppStatusStoreError> {
        let (exists,): (bool,) = sqlx::query_as(
            r#"
            SELECT EXISTS(
                SELECT 1
                FROM "WhatsAppLog"
                WHERE status = 'Queued'
                  AND "whatsAppMessageId" IS NULL
                  AND "deletedAt" IS NULL
                  AND "createdAt" > NOW() - INTERVAL '5 minutes'
            )
            "#,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }
}

#[cfg(test)]
mod whatsapp_store_unit_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn whatsapp_status_helpers_and_in_memory_store_cover_all_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            parse_whatsapp_db_status("failed"),
            Some(WhatsAppDeliveryStatus::Failed)
        );
        assert_eq!(parse_whatsapp_db_status("queued"), None);

        let rich = json!({
            "status": "failed",
            "timestamp": "not-a-unix-ts",
            "conversation": {
                "id": "conv-42",
                "origin": { "type": "utility" }
            },
            "errors": [{
                "title": "Undeliverable",
                "code": 131026,
                "detail": "Message undeliverable to recipient"
            }]
        });
        let msg = build_whatsapp_status_message(&rich).ok_or("expected message")?;
        assert!(msg.contains("Status: failed"));
        assert!(msg.contains("Timestamp: not-a-unix-ts"));
        assert!(msg.contains("Conversation: conv-42"));
        assert!(msg.contains("Origin: utility"));
        assert!(msg.contains("Error: Undeliverable - code=131026 - Message undeliverable"));

        let huge_ts = json!({ "timestamp": i64::MAX });
        let huge_msg = build_whatsapp_status_message(&huge_ts).ok_or("expected huge ts msg")?;
        assert!(huge_msg.contains("Timestamp:"));

        assert!(build_whatsapp_status_message(&json!({})).is_none());
        assert!(
            build_whatsapp_status_message(&json!({ "status": null, "errors": [{}] })).is_none()
        );

        let long_detail = "Z".repeat(MAX_WHATSAPP_STATUS_MESSAGE_LENGTH + 50);
        let truncated = build_whatsapp_status_message(&json!({
            "errors": [{ "detail": long_detail }]
        }))
        .ok_or("expected truncated msg")?;
        assert_eq!(
            truncated.chars().count(),
            MAX_WHATSAPP_STATUS_MESSAGE_LENGTH
        );
        assert!(truncated.ends_with("..."));

        // What a page says of it, in Meta's words.
        for (errors, says) in [
            (
                json!([{ "code": 131_026, "title": "Message undeliverable", "message": "(#131026) Message undeliverable",
                    "error_data": { "details": "Message Undeliverable." } }]),
                " Provider error: Message undeliverable (code 131026).",
            ),
            (
                json!([{ "code": 131_047, "title": "Re-engagement message",
                    "error_data": { "details": "More than 24 hours have passed since the customer last replied." } }]),
                " Provider error: Re-engagement message (code 131047): More than 24 hours have passed since the customer last replied.",
            ),
            (
                json!([{ "code": "131049", "message": "Message not delivered. " }]),
                " Provider error: Message not delivered (code 131049).",
            ),
            (json!([{ "title": "Undeliverable" }]), " Provider error: Undeliverable."),
            (json!([{ "code": 131_000, "detail": "Try later" }]), " Provider error: code 131000: Try later."),
            (json!([{}]), ""),
            (json!([]), ""),
            (json!(null), ""),
        ] {
            let report = json!({ "errors": errors });
            assert_eq!(
                whatsapp_page_line("wamid.1", WhatsAppDeliveryStatus::Failed, &report),
                format!("Delivery status: Failed. Message ID: wamid.1.{says}")
            );
        }
        assert_eq!(
            whatsapp_page_line(
                "wamid.1",
                WhatsAppDeliveryStatus::Read,
                &json!({ "errors": [{ "code": 1 }] })
            ),
            "Delivery status: Read. Message ID: wamid.1."
        );

        let mem = InMemoryWhatsAppStatusStore::new();
        mem.insert("m1", WhatsAppDeliveryStatus::Sent);
        assert_eq!(mem.get("m1"), Some(WhatsAppDeliveryStatus::Sent));
        assert_eq!(mem.snapshot().len(), 1);
        Ok(())
    }
}
