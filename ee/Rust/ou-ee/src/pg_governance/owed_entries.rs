//! The entry of a change that is queued in the transaction that writes the change
//! ([`ou_db_pg::AuditEmitter::owed_entry`]): once a record is changed its entry is on its way,
//! whatever becomes of this server, of the queue or of ClickHouse right after it.
//!
//! The entry is made of what the change is about to do, and waits. Once the change is written, the
//! server that made it has the entry say what the record came to hold, and lets it go. Where it
//! does not come to that, the entry goes by itself, as it was foreseen.

use super::{changes_of, gov_err_str, resolve_event_project_id, PgAuditLogRecorder, PROJECT_TABLE};
use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{AuditEvent, ToldChange};
use ou_workers::consumers::audit_log_write::audit_log_write_job;
use ou_workers::queues::QueueName;
use serde_json::{Map, Value};
use std::time::Duration;

/// How long the entry of a change waits for the server that makes the change.
const HELD_FOR: Duration = Duration::from_secs(60);

/// Where a job that stores one entry holds it.
const ENTRY: &str = "/data/rows/0";

impl PgAuditLogRecorder {
    /// Whether the project of `event` records what `event` tells of. Where its settings cannot be
    /// read, it may.
    pub(super) async fn keeps(&self, event: &AuditEvent, now: DateTime<Utc>) -> bool {
        // The change itself may switch a project's audit logs on or off.
        if event.table_name == PROJECT_TABLE {
            return true;
        }
        let Some(project_id) = resolve_event_project_id(event, None, None) else {
            return false;
        };
        let is_system = event.actor_type.eq_ignore_ascii_case("System");
        match self.load_project_settings(project_id, now).await {
            Ok(Some(settings)) => self.is_eligible(&settings, is_system, now).await,
            Ok(None) => false,
            Err(_) => true,
        }
    }

    /// The job that stores the entry of `change`, which is about to be written, `row` being the
    /// record a create is about to write.
    pub(super) async fn entry_to_come(
        &self,
        change: &ToldChange,
        row: Option<&Map<String, Value>>,
        now: DateTime<Utc>,
    ) -> Result<Option<JobWithRecord>, String> {
        let Some(entry) = self.entry_of_change(change, row, now).await? else {
            return Ok(None);
        };
        Ok(Some(JobWithRecord {
            queue: QueueName::AuditLogWrite.as_str(),
            idempotency_key: entry["_id"].as_str().unwrap_or_default().to_string(),
            payload: audit_log_write_job(&[entry]).payload,
            held_for: HELD_FOR,
        }))
    }

    /// Has the entry that was queued with `change` as `owed` say what the change came to, and lets
    /// it go. Where the queue does not answer, or has it no more, the entry is recorded like one
    /// that was not queued with its change: whichever comes first, it is stored once.
    pub(super) async fn settle(
        &self,
        change: &ToldChange,
        owed: &JobWithRecord,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let foreseen = owed.payload.pointer(ENTRY).and_then(Value::as_object);
        let mut entry = foreseen.cloned().unwrap_or_default();
        // What a deleted record held was all known before.
        if !matches!(change, ToldChange::Delete(..)) {
            let known = self.entry_of_change(change, None, now).await?;
            let Some(Value::Object(known)) = known else {
                // It came to nothing.
                return owed.take_back(&self.pool).await.map_err(gov_err_str);
            };
            // What cannot be read any more stays as it was foreseen, and it is the same entry.
            let is_known = |(column, value): &(String, Value)| {
                column != "_id" && !value.is_null() && *value != "[]"
            };
            entry.extend(known.into_iter().filter(is_known));
        }
        let entry = [Value::Object(entry)];
        let payload = audit_log_write_job(&entry).payload;
        let most = QueueName::AuditLogWrite.policy().retry.max_attempts;
        if let Ok(true) = owed.let_go_with(&self.pool, &payload, most).await {
            return Ok(());
        }
        self.write_audit_rows(&entry).await
    }

    async fn entry_of_change(
        &self,
        change: &ToldChange,
        row: Option<&Map<String, Value>>,
        now: DateTime<Utc>,
    ) -> Result<Option<Value>, String> {
        let event = change.event();
        match change {
            ToldChange::Create(_, lists) => {
                self.entry_of(event, row, None, lists.clone(), None, now)
                    .await
            }
            ToldChange::Update(update) => {
                let Some(changes) = changes_of(update) else {
                    return Ok(None);
                };
                let before = Some(&update.before);
                self.entry_of(event, row, before, Map::new(), Some(changes), now)
                    .await
            }
            ToldChange::Delete(_, before) => {
                self.entry_of(event, row, Some(before), Map::new(), None, now)
                    .await
            }
            ToldChange::Made(_) => self.entry_of(event, row, None, Map::new(), None, now).await,
        }
    }
}
