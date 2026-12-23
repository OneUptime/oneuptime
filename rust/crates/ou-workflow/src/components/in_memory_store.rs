//! In-memory [`BaseModelStore`] implementation for workflow tests and testkit fixtures.

use super::*;
use base64::Engine as _;
use parking_lot::Mutex;
use std::collections::BTreeSet;
use uuid::Uuid;

/// Thread-safe in-memory `BaseModelStore` enforcing project isolation and private-record refusal
/// (for tests).
#[derive(Debug, Default)]
pub struct InMemoryBaseModelStore {
    /// Map `(table_name, id)` -> record JSON object.
    records: Mutex<BTreeMap<(String, String), Map<String, Value>>>,
    /// Set of `(table_name, id)` explicitly flagged as private (or linked to private records).
    private_ids: Mutex<BTreeSet<(String, String)>>,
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

    fn matches_query(record: &Map<String, Value>, query: &Map<String, Value>) -> bool {
        for (k, expected) in query {
            let key = if k == "id" { "_id" } else { k.as_str() };
            let Some(actual) = record.get(key) else {
                return false;
            };
            if let Some(op_obj) = expected.as_object() {
                if op_obj.get("_type").and_then(Value::as_str) == Some("Includes") {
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
        self.records
            .lock()
            .insert((table_name.to_string(), id), data.clone());
        Ok(Value::Object(data))
    }

    async fn find_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        _select: Option<&Map<String, Value>>,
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
                results.push(Value::Object(rec.clone()));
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
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        if data.get("isPrivate").and_then(Value::as_bool) == Some(true)
            && PRIVATE_RECORD_TABLES.contains(&table_name)
        {
            return Err(WorkflowError::PrivateRecordRefused(
                workflow_private_record_refusal(table_name),
            ));
        }
        let project_id = principal.project_id.as_str();
        let priv_set = self.private_ids.lock().clone();
        let mut records = self.records.lock();
        let mut updated = Vec::new();
        for ((tbl, id), rec) in records.iter_mut() {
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
                for (k, v) in data {
                    if k != "_id" && k != "projectId" {
                        rec.insert(k.clone(), v.clone());
                    }
                }
                updated.push(Value::Object(rec.clone()));
                if updated.len() >= limit {
                    break;
                }
            }
        }
        Ok(updated)
    }

    async fn delete_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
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

    async fn load_file_by_id(
        &self,
        project_id: &str,
        file_id: &str,
    ) -> Result<Option<StoredWorkflowFile>, WorkflowError> {
        let records = self.records.lock();
        for ((tbl, id), rec) in records.iter() {
            if tbl == "File" && id.eq_ignore_ascii_case(file_id) {
                if let Some(file_proj) = rec.get("projectId").and_then(Value::as_str) {
                    if !file_proj.eq_ignore_ascii_case(project_id) {
                        return Ok(None);
                    }
                }
                return Ok(Some(stored_file_from_record(id, rec)));
            }
        }
        Ok(None)
    }

    async fn load_file_by_access_token(
        &self,
        project_id: &str,
        access_token: &str,
    ) -> Result<Option<StoredWorkflowFile>, WorkflowError> {
        let records = self.records.lock();
        for ((tbl, id), rec) in records.iter() {
            if tbl == "File"
                && rec
                    .get("accessToken")
                    .and_then(Value::as_str)
                    .is_some_and(|tok| tok == access_token)
            {
                if let Some(file_proj) = rec.get("projectId").and_then(Value::as_str) {
                    if !file_proj.eq_ignore_ascii_case(project_id) {
                        return Ok(None);
                    }
                }
                return Ok(Some(stored_file_from_record(id, rec)));
            }
        }
        Ok(None)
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

fn stored_file_from_record(id: &str, rec: &Map<String, Value>) -> StoredWorkflowFile {
    let name = rec
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("file")
        .to_string();
    let mime_type = rec
        .get("fileType")
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream")
        .to_string();
    let bytes = rec
        .get("file")
        .and_then(Value::as_str)
        .map(|s| {
            base64::engine::general_purpose::STANDARD
                .decode(s)
                .unwrap_or_else(|_| s.as_bytes().to_vec())
        })
        .unwrap_or_default();
    StoredWorkflowFile {
        id: id.to_string(),
        name,
        mime_type,
        bytes,
    }
}
