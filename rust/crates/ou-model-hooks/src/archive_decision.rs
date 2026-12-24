//! What people decide about the records OneUptime finds by itself: databases, message queues and
//! cloud resources (`onUpdateSuccess` of their services in Node). A job archives those nobody has
//! seen for a while, and brings one it archived back when it is seen again; both write round the
//! hooks. What comes here is a person's, an API key's or a workflow's, and goes before the jobs':
//!
//! - a record somebody archives stays in the archive: `autoArchivedAt`, which says that a job
//!   archived it, is cleared;
//! - one somebody restores stays out of it until it is seen again. Of a database and a queue
//!   `manuallyRestoredAt` says so, for as long as their clean-up heeds it; of a cloud resource it
//!   is the `autoArchivedAt` it keeps;
//! - labels somebody saves are theirs, also those a rule had attached (`automaticAssignments`),
//!   and the clean-up leaves a record with such a label alone.
//!
//! The times are written by the statement that archives or restores the records.

use crate::owner_feeds::forget_automatic_assignments;
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::{
    find_column, relation_id, DbError, HookContext, HookRegistryError, ModelHooks, OnUpdate,
    PgHookRegistry, UpdateBy,
};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// The kinds a job archives when nobody has seen them for a while.
const KINDS: [&str; 3] = ["CloudResource", "DatabaseServer", "MessageQueue"];

/// Registers the hooks of each kind.
pub(crate) fn register(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    for table in KINDS {
        registry.register_additional(table, Arc::new(ArchiveDecisionHooks))?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct ArchiveDecisionHooks;

#[async_trait]
impl ModelHooks for ArchiveDecisionHooks {
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let Some(is_archived) = update_by.data.get("isArchived") else {
            return Ok(());
        };
        let archives = is_archived.as_bool() == Some(true);
        let says_when_restored = find_column(ctx.table, "manuallyRestoredAt").is_some();
        let times = &mut update_by.server_set_columns;
        if archives || says_when_restored {
            times.insert("autoArchivedAt".to_string(), Value::Null);
        }
        if says_when_restored {
            let restored_at = if archives {
                Value::Null
            } else {
                Value::from(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true))
            };
            times.insert("manuallyRestoredAt".to_string(), restored_at);
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if find_column(ctx.table, "automaticAssignments").is_none() {
            return Ok(());
        }
        let labels = on_update.update_by.data.get("labels");
        let labels = labels.and_then(Value::as_array).into_iter().flatten();
        let labels: Vec<String> = labels.filter_map(relation_id::read).collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        for id in updated_ids {
            let (table, id) = (ctx.table.table_name, id.to_string());
            forget_automatic_assignments(ctx.service, table, &id, "labelIds", &labels).await;
        }
        Ok(())
    }
}
