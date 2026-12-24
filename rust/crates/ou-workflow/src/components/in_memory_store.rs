//! In-memory [`BaseModelStore`] implementation for workflow tests and testkit fixtures.

use super::*;
use ou_base_api::record_not_found;
use parking_lot::Mutex;
use std::collections::BTreeSet;

/// Thread-safe in-memory `BaseModelStore` enforcing project isolation and private-record refusal
/// (for tests).
#[derive(Debug, Default)]
pub struct InMemoryBaseModelStore {
    /// Map `(table_name, id)` -> record JSON object.
    records: Mutex<BTreeMap<(String, String), Map<String, Value>>>,
    /// Set of `(table_name, id)` explicitly flagged as private (or linked to private records).
    private_ids: Mutex<BTreeSet<(String, String)>>,
    /// What a read of the files the Markdown of a record shows answers, by the record's ID.
    markdown_files: Mutex<BTreeMap<Uuid, MarkdownFiles>>,
    /// What a read of the files a record holds answers, by the record's ID.
    attachments: Mutex<BTreeMap<Uuid, RecordAttachments>>,
}

impl InMemoryBaseModelStore {
    /// Inserts a record directly (for test setup). If `is_private` is `true`, marks it private.
    pub fn seed_record(
        &self,
        table_name: &str,
        project_id: &str,
        id: &str,
        mut fields: Map<String, Value>,
        is_private: bool,
    ) {
        fields.insert("_id".to_string(), Value::String(id.to_string()));
        fields.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        if is_private {
            fields.insert("isPrivate".to_string(), Value::Bool(true));
            self.private_ids
                .lock()
                .insert((table_name.to_string(), id.to_string()));
        }
        self.records
            .lock()
            .insert((table_name.to_string(), id.to_string()), fields);
    }

    /// Has a read of the files the Markdown of the record `id` shows answer `files`. How they are
    /// read and chosen is the database's to test.
    pub fn seed_markdown_files(&self, id: Uuid, files: MarkdownFiles) {
        self.markdown_files.lock().insert(id, files);
    }

    /// Has a read of the files the record `id` holds answer `files`.
    pub fn seed_attachments(&self, id: Uuid, files: RecordAttachments) {
        self.attachments.lock().insert(id, files);
    }

    fn matches_query(record: &Map<String, Value>, query: &Map<String, Value>) -> bool {
        for (k, expected) in query {
            let key = if k == "id" { "_id" } else { k.as_str() };
            let Some(actual) = record.get(key) else {
                return false;
            };
            if let Some(op_obj) = expected.as_object() {
                let operator = op_obj.get("_type").and_then(Value::as_str);
                if operator == Some("NotNull") {
                    if actual.is_null() {
                        return false;
                    }
                    continue;
                }
                if operator == Some("Includes") {
                    let allowed = op_obj
                        .get("value")
                        .and_then(Value::as_array)
                        .map(|arr| arr.contains(actual))
                        .unwrap_or(false);
                    if !allowed {
                        return false;
                    }
                    continue;
                }
                if key == "customFields" {
                    let Some(actual_obj) = actual.as_object() else {
                        return false;
                    };
                    let all_match = op_obj
                        .iter()
                        .all(|(cf_k, cf_v)| actual_obj.get(cf_k) == Some(cf_v));
                    if !all_match {
                        return false;
                    }
                    continue;
                }
            }
            if actual != expected {
                return false;
            }
        }
        true
    }
}

/// Moves the record that `row`, a new row of a state timeline, is about to the row's state,
/// as the database's hooks do.
fn move_record(
    records: &mut BTreeMap<(String, String), Map<String, Value>>,
    table_name: &str,
    row: &Map<String, Value>,
) {
    let (table, record_id, state_id, current) = match table_name {
        "IncidentStateTimeline" => (
            "Incident",
            "incidentId",
            "incidentStateId",
            "currentIncidentStateId",
        ),
        "AlertStateTimeline" => ("Alert", "alertId", "alertStateId", "currentAlertStateId"),
        _ => return,
    };
    let id = row.get(record_id).and_then(Value::as_str);
    let key = (table.to_string(), id.unwrap_or_default().to_string());
    if let (Some(record), Some(state)) = (records.get_mut(&key), row.get(state_id)) {
        record.insert(current.to_string(), state.clone());
    }
}

/// `record` with the related records whose fields `select` names, as a database joins them.
fn joined(
    records: &BTreeMap<(String, String), Map<String, Value>>,
    table_name: &str,
    record: &Map<String, Value>,
    select: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut joined = record.clone();
    let relations = ou_db_pg::find_table(table_name).map(PgTableDescriptor::relations);
    for relation in relations.unwrap_or_default() {
        let name = relation.property_name;
        if !select.is_some_and(|select| select.get(name).is_some_and(Value::is_object)) {
            continue;
        }
        let id = relation
            .join_column
            .and_then(|column| record.get(column)?.as_str());
        let related = id.and_then(|id| {
            let key = (relation.target_table.to_string(), id.to_string());
            records.get(&key)
        });
        if let Some(related) = related {
            joined.insert(name.to_string(), Value::Object(related.clone()));
        }
    }
    joined
}

#[async_trait]
impl BaseModelStore for InMemoryBaseModelStore {
    async fn is_private_record(&self, table_name: &str, record_id: &str) -> bool {
        if self
            .private_ids
            .lock()
            .contains(&(table_name.to_string(), record_id.to_string()))
        {
            return true;
        }
        self.records
            .lock()
            .get(&(table_name.to_string(), record_id.to_string()))
            .and_then(|r| r.get("isPrivate"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    async fn create_one(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        mut data: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let project_id = principal.project_id.as_str();
        if data.get("isPrivate").and_then(Value::as_bool) == Some(true)
            && PRIVATE_RECORD_TABLES.contains(&table_name)
        {
            return Err(WorkflowError::PrivateRecordRefused(
                workflow_private_record_refusal(table_name),
            ));
        }
        let id = data
            .get("_id")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        data.insert("_id".to_string(), Value::String(id.clone()));
        data.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        let mut records = self.records.lock();
        records.insert((table_name.to_string(), id), data.clone());
        move_record(&mut records, table_name, &data);
        Ok(Value::Object(data))
    }

    async fn find_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        select: Option<&Map<String, Value>>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        let project_id = principal.project_id.as_str();
        let priv_set = self.private_ids.lock().clone();
        let records = self.records.lock();
        let mut results = Vec::new();
        for ((tbl, id), rec) in records.iter() {
            if tbl != table_name {
                continue;
            }
            if rec.get("projectId").and_then(Value::as_str) != Some(project_id) {
                continue;
            }
            if priv_set.contains(&(tbl.clone(), id.clone()))
                || rec.get("isPrivate").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            if Self::matches_query(rec, query) {
                let joined = joined(&records, table_name, rec, select);
                results.push(Value::Object(joined));
                if results.len() >= limit {
                    break;
                }
            }
        }
        Ok(results)
    }

    async fn update_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        let project_id = principal.project_id.as_str();
        let priv_set = self.private_ids.lock().clone();
        let mut records = self.records.lock();
        let matching = records.iter_mut().filter(|((tbl, id), rec)| {
            tbl == table_name
                && rec.get("projectId").and_then(Value::as_str) == Some(project_id)
                && !priv_set.contains(&(tbl.clone(), id.clone()))
                && rec.get("isPrivate").and_then(Value::as_bool) != Some(true)
                && Self::matches_query(rec, query)
        });
        let mut updated = 0;
        for (_, rec) in matching.skip(skip).take(limit) {
            for (k, v) in data {
                if k != "_id" && k != "projectId" {
                    rec.insert(k.clone(), v.clone());
                }
            }
            updated += 1;
        }
        Ok(updated)
    }

    async fn delete_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        let project_id = principal.project_id.as_str();
        let priv_set = self.private_ids.lock().clone();
        let mut records = self.records.lock();
        let keys_to_remove: Vec<(String, String)> = records
            .iter()
            .filter(|((tbl, id), rec)| {
                tbl == table_name
                    && rec.get("projectId").and_then(Value::as_str) == Some(project_id)
                    && !priv_set.contains(&(tbl.clone(), id.clone()))
                    && rec.get("isPrivate").and_then(Value::as_bool) != Some(true)
                    && Self::matches_query(rec, query)
            })
            .skip(skip)
            .take(limit)
            .map(|(k, _)| k.clone())
            .collect();
        let count = keys_to_remove.len();
        for k in keys_to_remove {
            records.remove(&k);
        }
        Ok(count)
    }

    async fn list_project_incident_severities(
        &self,
        project_id: &str,
    ) -> Result<Vec<IncidentSeveritySummary>, WorkflowError> {
        let records = self.records.lock();
        let mut severities: Vec<IncidentSeveritySummary> = records
            .iter()
            .filter(|((tbl, _), rec)| {
                tbl == "IncidentSeverity"
                    && rec.get("projectId").and_then(Value::as_str) == Some(project_id)
            })
            .map(|((_, id), rec)| {
                let name = rec
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let order = rec
                    .get("order")
                    .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
                    .unwrap_or(i64::MAX);
                let is_archived = rec.get("isArchived").and_then(Value::as_bool) == Some(true);
                IncidentSeveritySummary {
                    id: id.clone(),
                    name,
                    order,
                    is_archived,
                }
            })
            .collect();
        severities.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        Ok(severities)
    }

    async fn create_one_with_misc(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        mut data: Map<String, Value>,
        misc_data_props: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        if let Some(tpl_id) = misc_data_props
            .get("createdIncidentTemplateId")
            .and_then(Value::as_str)
        {
            data.insert(
                "createdIncidentTemplateId".to_string(),
                Value::String(tpl_id.to_string()),
            );
        }
        let created = self.create_one(table_name, principal, data).await?;
        let created_id = created
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !created_id.is_empty() {
            let (owner_user_tbl, owner_team_tbl, record_col) = match table_name {
                "Incident" => (
                    Some("IncidentOwnerUser"),
                    Some("IncidentOwnerTeam"),
                    "incidentId",
                ),
                "Alert" => (Some("AlertOwnerUser"), Some("AlertOwnerTeam"), "alertId"),
                "Monitor" => (
                    Some("MonitorOwnerUser"),
                    Some("MonitorOwnerTeam"),
                    "monitorId",
                ),
                _ => (None, None, ""),
            };
            if let (Some(tbl), Some(users)) = (
                owner_user_tbl,
                misc_data_props.get("ownerUsers").and_then(Value::as_array),
            ) {
                for user in users {
                    let uid = user
                        .as_str()
                        .or_else(|| user.get("_id").and_then(Value::as_str))
                        .unwrap_or_default();
                    if !uid.is_empty() {
                        let mut link = Map::new();
                        link.insert(record_col.to_string(), Value::String(created_id.clone()));
                        link.insert("userId".to_string(), Value::String(uid.to_string()));
                        let _ = self.create_one(tbl, principal, link).await;
                    }
                }
            }
            if let (Some(tbl), Some(teams)) = (
                owner_team_tbl,
                misc_data_props.get("ownerTeams").and_then(Value::as_array),
            ) {
                for team in teams {
                    let tid = team
                        .as_str()
                        .or_else(|| team.get("_id").and_then(Value::as_str))
                        .unwrap_or_default();
                    if !tid.is_empty() {
                        let mut link = Map::new();
                        link.insert(record_col.to_string(), Value::String(created_id.clone()));
                        link.insert("teamId".to_string(), Value::String(tid.to_string()));
                        let _ = self.create_one(tbl, principal, link).await;
                    }
                }
            }
        }
        Ok(created)
    }

    async fn resolve_project_member_user_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
        emails: &[String],
    ) -> Result<Vec<String>, WorkflowError> {
        let records = self.records.lock();
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        let any_seeded_users = records.keys().any(|(tbl, _)| tbl == "User");
        for uid in user_ids {
            let has_user = records.iter().any(|((tbl, id), rec)| {
                tbl == "User"
                    && id.eq_ignore_ascii_case(uid)
                    && rec
                        .get("projectId")
                        .and_then(Value::as_str)
                        .is_none_or(|p| p == project_id)
            });
            if (has_user || !any_seeded_users) && seen.insert(uid.to_lowercase()) {
                found.push(uid.clone());
            }
        }
        for email in emails {
            let wanted = email.trim().to_lowercase();
            for ((tbl, id), rec) in records.iter() {
                if tbl == "User"
                    && rec
                        .get("email")
                        .and_then(Value::as_str)
                        .is_some_and(|e| e.trim().to_lowercase() == wanted)
                    && seen.insert(id.to_lowercase())
                {
                    found.push(id.clone());
                }
            }
        }
        Ok(found)
    }

    async fn markdown_files(
        &self,
        table: &'static PgTableDescriptor,
        _principal: &RunPrincipal,
        record_id: Uuid,
    ) -> Result<MarkdownFiles, WorkflowError> {
        let seeded = self.markdown_files.lock().get(&record_id).cloned();
        seeded.ok_or_else(|| WorkflowError::NotFound(record_not_found(table).to_string()))
    }

    async fn attachments(
        &self,
        table: &'static PgTableDescriptor,
        _principal: &RunPrincipal,
        record_id: Uuid,
    ) -> Result<RecordAttachments, WorkflowError> {
        let seeded = self.attachments.lock().get(&record_id).cloned();
        seeded.ok_or_else(|| WorkflowError::NotFound(record_not_found(table).to_string()))
    }

    async fn find_or_create_project_label(
        &self,
        project_id: &str,
        label_name: &str,
    ) -> Result<Option<String>, WorkflowError> {
        let trimmed = label_name.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let wanted_lower = trimmed.to_lowercase();
        let mut records = self.records.lock();
        for ((tbl, id), rec) in records.iter() {
            if tbl == "Label"
                && rec.get("projectId").and_then(Value::as_str) == Some(project_id)
                && rec
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.trim().to_lowercase() == wanted_lower)
            {
                return Ok(Some(id.clone()));
            }
        }
        let id = Uuid::new_v4().to_string();
        let mut rec = Map::new();
        rec.insert("_id".to_string(), Value::String(id.clone()));
        rec.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        rec.insert("name".to_string(), Value::String(trimmed.to_string()));
        rec.insert(
            "color".to_string(),
            Value::String(crate::huntress::pick_color_for_name(trimmed).to_string()),
        );
        records.insert(("Label".to_string(), id.clone()), rec);
        Ok(Some(id))
    }
}
