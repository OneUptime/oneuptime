//! What a server process writes to the instance's change log as it starts
//! (`InstanceChangeEvent`, kinds `process-started` and `version-changed`),
//! as the Node release's `InstanceChangeRecorder.recordProcessStarted`
//! writes them (`Server/Utils/InstanceHealth/InstanceChangeRecorder.ts`,
//! `InstanceChangeEventWrites.ts`): OneUptime Health shows them beside what
//! needed attention, so an upgrade leaves a trace.

use chrono::{DateTime, Utc};
use ou_config::js;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A process started (`InstanceChangeKind.ProcessStarted`).
pub const PROCESS_STARTED: &str = "process-started";
/// The version changed (`InstanceChangeKind.VersionChanged`).
pub const VERSION_CHANGED: &str = "version-changed";
/// `ColumnLength.ShortText`.
const SHORT_TEXT: usize = 100;
/// `ColumnLength.LongText`.
const LONG_TEXT: usize = 500;

const LAST_VERSION_QUERY: &str = r#"SELECT "_id", "appVersion" FROM "InstanceChangeEvent"
  WHERE "deletedAt" IS NULL
    AND "kind" IN ($1, $2)
    AND "appVersion" IS NOT NULL
    AND btrim("appVersion") <> ''
    AND lower(btrim("appVersion")) <> 'unknown'
  ORDER BY "occurredAt" DESC, "_id" DESC
  LIMIT 1"#;

const WRITE_QUERY: &str = r#"INSERT INTO "InstanceChangeEvent" ("_id", "kind", "occurredAt",
    "appVersion", "actorUserId", "summary", "metadata", "dedupeKey", "version")
  VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, 1)
  ON CONFLICT ("dedupeKey") WHERE "dedupeKey" IS NOT NULL
    DO NOTHING
  RETURNING "_id""#;

/// A version that names a release: not blank, and not the "unknown" an
/// unset one says (`isKnownAppVersion`).
pub fn is_known_app_version(version: &str) -> bool {
    let trimmed = js::trim(version);
    !trimmed.is_empty() && trimmed.to_lowercase() != "unknown"
}

/// `text`, or `otherwise` when it is empty (JavaScript's `text || otherwise`).
fn or_else<'a>(text: &'a str, otherwise: &'a str) -> &'a str {
    if text.is_empty() {
        otherwise
    } else {
        text
    }
}

/// The entry's sentence for a process that started
/// (`getInstanceChangeSummary` for `process-started`).
pub fn process_started_summary(role: &str, hostname: &str, app_version: &str) -> String {
    format!(
        "A {} process started on {}, running {}.",
        or_else(role, "OneUptime"),
        or_else(hostname, "a host with no name"),
        or_else(app_version, "a version with no name"),
    )
}

/// The entry's sentence for a new version (`getInstanceChangeSummary` for
/// `version-changed`).
pub fn version_changed_summary(from_version: &str, app_version: &str) -> String {
    format!(
        "The version changed from {} to {}.",
        or_else(from_version, "an earlier one"),
        or_else(app_version, "a version with no name"),
    )
}

/// The version the last process that started recorded, and its entry
/// (`InstanceChangeVersionRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastVersion {
    /// The entry that recorded it.
    pub event_id: String,
    /// The version.
    pub app_version: String,
}

/// The version the latest `process-started` or `version-changed` entry
/// recorded, of those that name one (`readLastVersion`).
pub async fn read_last_version(pool: &PgPool) -> Result<Option<LastVersion>, sqlx::Error> {
    let row: Option<(Uuid, Option<String>)> = sqlx::query_as(LAST_VERSION_QUERY)
        .bind(PROCESS_STARTED)
        .bind(VERSION_CHANGED)
        .fetch_optional(pool)
        .await?;
    Ok(row.and_then(|(event_id, app_version)| {
        Some(LastVersion {
            event_id: event_id.to_string(),
            app_version: app_version.filter(|version| !version.is_empty())?,
        })
    }))
}

/// An entry to write (`InstanceChangeEventToWrite`): no person is behind
/// those a process writes.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceChange {
    /// [`PROCESS_STARTED`] or [`VERSION_CHANGED`].
    pub kind: &'static str,
    /// When it happened.
    pub occurred_at: DateTime<Utc>,
    /// The release it happened on.
    pub app_version: String,
    /// The sentence the change log shows.
    pub summary: String,
    /// What else it records.
    pub metadata: Value,
    /// A change more than one process may write is written once per key.
    pub dedupe_key: Option<String>,
}

/// Writes `change`, each text cut to its column; whether it was written, as
/// one with a key already written is not (`writeInstanceChangeEvent`).
pub async fn write_instance_change(
    pool: &PgPool,
    change: &InstanceChange,
) -> Result<bool, sqlx::Error> {
    let written = sqlx::query(WRITE_QUERY)
        .bind(Uuid::now_v7())
        .bind(change.kind)
        .bind(change.occurred_at)
        .bind(js::substring(&change.app_version, SHORT_TEXT))
        .bind(None::<Uuid>)
        .bind(js::substring(&change.summary, LONG_TEXT))
        .bind(change.metadata.to_string())
        .bind(
            change
                .dedupe_key
                .as_deref()
                .map(|key| js::substring(key, LONG_TEXT)),
        )
        .fetch_optional(pool)
        .await?;
    Ok(written.is_some())
}

/// What a process that started writes: that it started, and that the
/// version changed when it runs a known version other than the one `last`
/// recorded (`recordProcessStarted`).
pub fn process_started_changes(
    role: &str,
    hostname: &str,
    app_version: &str,
    last: Option<&LastVersion>,
    now: DateTime<Utc>,
) -> Vec<InstanceChange> {
    let mut changes = vec![InstanceChange {
        kind: PROCESS_STARTED,
        occurred_at: now,
        app_version: app_version.to_string(),
        summary: process_started_summary(role, hostname, app_version),
        metadata: json!({ "role": role, "hostname": hostname }),
        dedupe_key: None,
    }];
    if let Some(last) = last {
        if is_known_app_version(app_version) && last.app_version != app_version {
            changes.push(InstanceChange {
                kind: VERSION_CHANGED,
                occurred_at: now,
                app_version: app_version.to_string(),
                summary: version_changed_summary(&last.app_version, app_version),
                metadata: json!({
                    "fromVersion": last.app_version,
                    "role": role,
                    "hostname": hostname,
                }),
                dedupe_key: Some(format!("version-changed:{}:{app_version}", last.event_id)),
            });
        }
    }
    changes
}

/// Writes that this process started with `role` on `hostname`, running
/// `app_version`, and that the version changed when it did; a failure is
/// logged, never returned (`InstanceChangeRecorder.recordProcessStarted`).
/// The kinds written.
pub async fn record_process_started(
    pool: &PgPool,
    role: &str,
    hostname: &str,
    app_version: &str,
    now: DateTime<Utc>,
) -> Vec<&'static str> {
    let mut written = Vec::new();
    // Read first: what this process compares its version with.
    let result = async {
        let last = read_last_version(pool).await?;
        for change in process_started_changes(role, hostname, app_version, last.as_ref(), now) {
            if write_instance_change(pool, &change).await? {
                written.push(change.kind);
            }
        }
        Ok::<_, sqlx::Error>(())
    }
    .await;
    if let Err(err) = result {
        tracing::warn!("OneUptime Health could not record that this process started: {err}");
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last(version: &str) -> LastVersion {
        LastVersion {
            event_id: "0193d6a1-7c9d-7000-8000-000000000001".to_string(),
            app_version: version.to_string(),
        }
    }

    #[test]
    fn the_sentences_say_what_the_node_release_says() {
        assert_eq!(
            process_started_summary("worker", "oneuptime-worker-7c9d", "19.0.0"),
            "A worker process started on oneuptime-worker-7c9d, running 19.0.0."
        );
        assert_eq!(
            process_started_summary("", "", ""),
            "A OneUptime process started on a host with no name, running a version with no name."
        );
        assert_eq!(
            version_changed_summary("18.8.0", "19.0.0"),
            "The version changed from 18.8.0 to 19.0.0."
        );
        assert_eq!(
            version_changed_summary("", ""),
            "The version changed from an earlier one to a version with no name."
        );
    }

    #[test]
    fn a_version_is_known_unless_blank_or_unknown() {
        assert!(is_known_app_version("19.0.0"));
        assert!(is_known_app_version(" 19.0.0 "));
        assert!(!is_known_app_version(""));
        assert!(!is_known_app_version("  "));
        assert!(!is_known_app_version("unknown"));
        assert!(!is_known_app_version(" UNKNOWN "));
    }

    #[test]
    fn a_process_that_runs_a_new_version_says_so_once_per_last_entry() -> Result<(), String> {
        let now = DateTime::from_timestamp_millis(1_797_404_400_000).ok_or("a time")?;
        let first = process_started_changes("all", "oneuptime-7c9d", "18.8.0", None, now);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].kind, PROCESS_STARTED);
        assert_eq!(
            first[0].metadata,
            json!({ "role": "all", "hostname": "oneuptime-7c9d" })
        );
        assert_eq!(first[0].dedupe_key, None);

        let same = process_started_changes(
            "all",
            "oneuptime-7c9d",
            "18.8.0",
            Some(&last("18.8.0")),
            now,
        );
        assert_eq!(same.len(), 1);

        let unknown = process_started_changes(
            "all",
            "oneuptime-7c9d",
            "unknown",
            Some(&last("18.8.0")),
            now,
        );
        assert_eq!(unknown.len(), 1);

        let upgraded = process_started_changes(
            "worker",
            "oneuptime-worker-7c9d",
            "19.0.0",
            Some(&last("18.8.0")),
            now,
        );
        assert_eq!(upgraded.len(), 2);
        let changed = &upgraded[1];
        assert_eq!(changed.kind, VERSION_CHANGED);
        assert_eq!(
            changed.summary,
            "The version changed from 18.8.0 to 19.0.0."
        );
        assert_eq!(
            changed.metadata,
            json!({
                "fromVersion": "18.8.0",
                "role": "worker",
                "hostname": "oneuptime-worker-7c9d",
            })
        );
        assert_eq!(
            changed.dedupe_key.as_deref(),
            Some("version-changed:0193d6a1-7c9d-7000-8000-000000000001:19.0.0")
        );
        Ok(())
    }
}
