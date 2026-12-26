//! The hooks of the reminder rules of incidents, alerts and scheduled maintenance.
//!
//! A change that can alter when a reminder goes out has the next reminders of the project's open
//! records worked out again ([`ReminderRulesChange`]). Any other leaves them when they are: another
//! name, another message, or that somebody else is reminded. The Dashboard sends the whole rule
//! with each save, so what is written is held against what the rule was.

use super::*;
use crate::hooks::feeds::extract_relation_ids;
use crate::next_reminders::ReminderRulesChange;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_model_hooks::column_value::to_stored_boolean;
use sqlx::PgConnection;
use std::collections::{BTreeSet, HashMap};

/// The lists that limit which records a rule reminds of.
const LISTS: [&str; 3] = ["labels", "incidentSeverities", "alertSeverities"];

/// Whether a rule is on, as its table holds it: one with conditions says so in them.
fn is_on(rule: &PgRow) -> bool {
    let switch = match rule.get("criteria") {
        Some(Value::Object(conditions)) => conditions.get("isEnabled"),
        _ => rule.get("isEnabled"),
    };
    to_stored_boolean(switch) == Some(true)
}

/// Has the next reminders worked out again, in the transaction that changes the rules.
async fn queue(
    connection: &mut PgConnection,
    kind: ReminderRecordKind,
    project_id: Uuid,
) -> Result<(), DbError> {
    let change = ReminderRulesChange {
        kind,
        project_id,
        changed_at: Utc::now(),
    };
    let queued = change.queue_on(connection).await;
    queued.map_err(|error| DbError::Database(error.to_string()))
}

/// A rule that is made, updated or moved.
#[derive(Debug)]
struct RuleWrite {
    kind: ReminderRecordKind,
    /// Whether another rule can come before it now.
    is_move: bool,
    /// Of an update that writes lists of the rules: the version of each rule that had the same
    /// entries in them when it was read.
    same_lists: Option<HashMap<String, Value>>,
}

impl RuleWrite {
    /// Whether it changes a list of the rule, which was `before`. One of another version than the
    /// one that was read may have had other entries by then.
    fn changes_a_list(&self, before: &PgRow) -> bool {
        self.same_lists
            .as_ref()
            .is_some_and(|rules| rules.get(&id_of(before, "_id")) != before.get("version"))
    }
}

#[async_trait]
impl WritesWithRecord for RuleWrite {
    fn columns(&self) -> &'static [&'static str] {
        // What decides when a reminder goes out comes after the first three.
        match self.kind {
            ReminderRecordKind::Incident | ReminderRecordKind::Alert => &[
                "_id",
                "version",
                "projectId",
                "criteria",
                "isEnabled",
                "order",
                "reminderIntervalInMinutes",
                "stopRemindersOnState",
            ],
            ReminderRecordKind::ScheduledMaintenance => &[
                "_id",
                "version",
                "projectId",
                "criteria",
                "isEnabled",
                "order",
                "reminderIntervalInMinutes",
                "stopRemindersOnState",
                "remindWhileScheduled",
            ],
        }
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let mut deciding = self.columns().iter().skip(3);
        let can_alter_them = self.is_move
            || deciding.any(|column| before.get(*column) != after.get(*column))
            || self.changes_a_list(before);
        if !can_alter_them || !(is_on(before) || is_on(after)) {
            return Ok(());
        }
        let project_id = Uuid::parse_str(&id_of(after, "projectId"))
            .map_err(|error| DbError::Database(format!("projectId of a reminder rule: {error}")))?;
        queue(connection, self.kind, project_id).await
    }
}

/// The projects that lose a rule that is on.
#[derive(Debug)]
struct RulesGone {
    kind: ReminderRecordKind,
    projects: BTreeSet<Uuid>,
}

#[async_trait]
impl ReadsWithDelete for RulesGone {
    async fn before(&self, _connection: &mut PgConnection) -> Result<(), DbError> {
        Ok(())
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        for project_id in &self.projects {
            queue(connection, self.kind, *project_id).await?;
        }
        Ok(())
    }
}

/// The hooks of the rules of one kind of record.
pub(super) struct ReminderRuleHooks(pub(super) ReminderRecordKind);

#[async_trait]
impl ModelHooks for ReminderRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by.writes.push(Arc::new(RuleWrite {
            kind: self.0,
            is_move: false,
            same_lists: None,
        }));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let written = LISTS
            .into_iter()
            .filter(|list| update_by.data.contains_key(*list));
        let lists: Vec<&str> = written.collect();
        let mut same_lists = None;
        if !lists.is_empty() {
            let mut select = columns(&["version"]);
            select.extend(
                lists
                    .iter()
                    .map(|list| ((*list).to_string(), json!({ "_id": true }))),
            );
            let rules = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let entries = |rule: &PgRow, list: &str| -> BTreeSet<String> {
                extract_relation_ids(rule.get(list)).into_iter().collect()
            };
            let has_them = |rule: &PgRow| {
                let mut lists = lists.iter();
                lists.all(|list| entries(rule, list) == entries(&update_by.data, list))
            };
            let version = |rule: &PgRow| rule.get("version").cloned().unwrap_or_default();
            let same = rules.iter().filter(|rule| has_them(rule));
            same_lists = Some(
                same.map(|rule| (id_of(rule, "_id"), version(rule)))
                    .collect(),
            );
        }
        update_by.writes.push(Arc::new(RuleWrite {
            kind: self.0,
            is_move: false,
            same_lists,
        }));
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&["projectId", "isEnabled"]);
        let rules = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        // Read as whether the rule is on, with conditions or without.
        let on = |rule: &&PgRow| to_stored_boolean(rule.get("isEnabled")) == Some(true);
        let projects = rules
            .iter()
            .filter(on)
            .filter_map(|rule| Uuid::parse_str(&id_of(rule, "projectId")).ok());
        delete_by.reads.push(Arc::new(RulesGone {
            kind: self.0,
            projects: projects.collect(),
        }));
        Ok(OnDelete::new(delete_by))
    }

    fn writes_with_move(&self) -> Vec<Arc<dyn WritesWithRecord>> {
        vec![Arc::new(RuleWrite {
            kind: self.0,
            is_move: true,
            same_lists: None,
        })]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another save may have given it other labels between the read and the write.
    #[test]
    fn the_lists_of_a_rule_saved_since_it_was_read_count_as_changed() {
        let id = "5b8e7a52-3f0c-4d6b-9a1e-2c4f6d8b0a13";
        let read_at = |version: i64| RuleWrite {
            kind: ReminderRecordKind::Alert,
            is_move: false,
            same_lists: Some(HashMap::from([(id.to_string(), json!(version))])),
        };
        let stored = PgRow::from_iter([
            ("_id".to_string(), json!(id)),
            ("version".to_string(), json!(4)),
        ]);
        assert!(!read_at(4).changes_a_list(&stored));
        assert!(read_at(3).changes_a_list(&stored));
    }
}
