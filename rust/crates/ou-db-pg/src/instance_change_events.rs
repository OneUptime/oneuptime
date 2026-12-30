//! The instance's change log (`InstanceChangeEvent`), written as the Node
//! release writes it (`writeInstanceChangeEvent`,
//! `Server/Utils/InstanceHealth/InstanceChangeEventWrites.ts`): OneUptime
//! Health shows each change beside what needed attention. Every kind is
//! written here: the schema migrations a run applied (`ou-setup`), and a
//! process that started and the version it changed to (`ou-admin`).

use chrono::{DateTime, Utc};
use ou_config::js;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// `ColumnLength.ShortText`: the longest `appVersion` kept.
pub const SHORT_TEXT: usize = 100;
/// `ColumnLength.LongText`: the longest `summary` and `dedupeKey` kept.
pub const LONG_TEXT: usize = 500;

const WRITE_QUERY: &str = r#"INSERT INTO "InstanceChangeEvent" ("_id", "kind", "occurredAt",
    "appVersion", "actorUserId", "summary", "metadata", "dedupeKey", "version",
    "createdByActorType")
  VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, 1, 'System')
  ON CONFLICT ("dedupeKey") WHERE "dedupeKey" IS NOT NULL
    DO NOTHING
  RETURNING "_id""#;

/// A change to write (`InstanceChangeEventToWrite`).
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceChangeEventToWrite {
    /// What changed (`InstanceChangeKind`): `migrations-ran`,
    /// `process-started`, `version-changed` or `settings-changed`.
    pub kind: String,
    /// When it happened.
    pub occurred_at: DateTime<Utc>,
    /// The release it happened on.
    pub app_version: Option<String>,
    /// The person who made it; none for what a process does.
    pub actor_user_id: Option<Uuid>,
    /// The sentence the change log shows.
    pub summary: String,
    /// What else it records.
    pub metadata: Option<Value>,
    /// A change more than one process may write is written once per key.
    pub dedupe_key: Option<String>,
}

impl InstanceChangeEventToWrite {
    /// Its texts cut to their columns, by their start (`fitShort`,
    /// `fitLong`): the release, the sentence and the key.
    pub fn fitted(&self) -> (Option<String>, String, Option<String>) {
        (
            self.app_version
                .as_deref()
                .map(|version| js::substring(version, SHORT_TEXT)),
            js::substring(&self.summary, LONG_TEXT),
            self.dedupe_key
                .as_deref()
                .map(|key| js::substring(key, LONG_TEXT)),
        )
    }
}

/// Writes `event`: whether it was written, as one whose `dedupe_key` was
/// written before is not (`writeInstanceChangeEvent`).
pub async fn write_instance_change_event(
    pool: &PgPool,
    event: &InstanceChangeEventToWrite,
) -> Result<bool, sqlx::Error> {
    let (app_version, summary, dedupe_key) = event.fitted();
    let written = sqlx::query(WRITE_QUERY)
        .bind(Uuid::now_v7())
        .bind(&event.kind)
        .bind(event.occurred_at)
        .bind(app_version)
        .bind(event.actor_user_id)
        .bind(summary)
        .bind(event.metadata.as_ref().map(Value::to_string))
        .bind(dedupe_key)
        .fetch_optional(pool)
        .await?;
    Ok(written.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_texts_are_cut_to_their_columns_by_their_start() {
        let event = InstanceChangeEventToWrite {
            kind: "version-changed".to_string(),
            occurred_at: Utc::now(),
            app_version: Some("v".repeat(150)),
            actor_user_id: None,
            summary: "s".repeat(600),
            metadata: None,
            dedupe_key: Some("k".repeat(501)),
        };
        let (app_version, summary, dedupe_key) = event.fitted();
        assert_eq!(app_version, Some("v".repeat(SHORT_TEXT)));
        assert_eq!(summary, "s".repeat(LONG_TEXT));
        assert_eq!(dedupe_key, Some("k".repeat(LONG_TEXT)));

        let short = InstanceChangeEventToWrite {
            app_version: None,
            summary: "A all process started.".to_string(),
            dedupe_key: None,
            ..event
        };
        assert_eq!(
            short.fitted(),
            (None, "A all process started.".to_string(), None)
        );
    }
}
