//! Node/MCP-parity Security, Data Security, RUM, Code Repository, SLO, Insight, Exception,
//! and Telemetry Resource PostgreSQL read tools on [`PgClickHouseToolExecutor`] (`#16581`).
//!
//! Every tool executes via [`PgClickHouseToolExecutor::pg_reader`], applying full viewer RBAC,
//! schema-advertised filters, pagination (`skip`/`limit`), and child/relation enrichment.

use std::collections::HashSet;

use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::PgRow;
use serde_json::{json, Map, Value};

use super::action_tools::{format_db_error, pg_table};
use super::pg_viewer_reads::{
    is_rbac_refusal, pg_bool, pg_f64, pg_i64, pg_plain, pg_select_cols, pg_sort, pg_str,
    pg_timestamp,
};
use super::*;
use crate::agentic::ToolExecutionOutcome;

fn arg_skip(args: &Value) -> u64 {
    args.get("skip")
        .and_then(Value::as_i64)
        .map(|s| s.clamp(0, 500) as u64)
        .unwrap_or(0)
}

fn contains_ci(haystack: Option<&str>, needle: &str) -> bool {
    haystack.is_some_and(|h| {
        h.to_ascii_lowercase()
            .contains(&needle.to_ascii_lowercase())
    })
}

fn related_str(row: &PgRow, relation: &str, key: &str) -> Option<String> {
    let obj = row.get(relation)?.as_object()?;
    let val = obj.get(key)?;
    match val.as_object() {
        Some(wrapped) if wrapped.contains_key("_type") => wrapped
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => val.as_str().map(str::to_string),
    }
}

fn related_names(row: &PgRow, relation: &str) -> Vec<String> {
    row.get(relation)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.get("name")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .collect()
        })
        .unwrap_or_default()
}

fn json_array_has_ci(val: Option<&Value>, needle: &str) -> bool {
    let want = needle.to_ascii_lowercase();
    match val {
        Some(Value::Array(items)) => items.iter().any(|item| match item {
            Value::String(s) => s.to_ascii_lowercase().contains(&want),
            other => other.to_string().to_ascii_lowercase().contains(&want),
        }),
        Some(Value::String(s)) => s.to_ascii_lowercase().contains(&want),
        Some(other) => other.to_string().to_ascii_lowercase().contains(&want),
        None => false,
    }
}

impl PgClickHouseToolExecutor {
    /// `query_security_cases`: filters by `securityCaseId`, `status` (matching status name),
    /// `entity`, `limit`, `skip`; resolves status/priority names, assignee, and detections count.
    pub(super) async fn tool_query_security_cases(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("SecurityCase")?;
        let limit = u32::try_from(arg_limit(args, 20, 100)).unwrap_or(20);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "securityCaseId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        }
        let sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("caseNumber".to_string(), json!(true)),
            ("caseNumberWithPrefix".to_string(), json!(true)),
            ("title".to_string(), json!(true)),
            ("description".to_string(), json!(true)),
            ("verdict".to_string(), json!(true)),
            ("source".to_string(), json!(true)),
            ("entities".to_string(), json!(true)),
            ("mitreTactics".to_string(), json!(true)),
            ("mitreTechniques".to_string(), json!(true)),
            ("detectionCount".to_string(), json!(true)),
            ("securityCaseStatusId".to_string(), json!(true)),
            ("securityCasePriorityId".to_string(), json!(true)),
            ("securityCaseStatus".to_string(), json!({ "name": true })),
            ("securityCasePriority".to_string(), json!({ "name": true })),
            (
                "assignedToUser".to_string(),
                json!({ "_id": true, "name": true }),
            ),
            (
                "assignedToTeam".to_string(),
                json!({ "_id": true, "name": true }),
            ),
            ("createdAt".to_string(), json!(true)),
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let status_filter = arg_str(args, "status").map(str::to_ascii_lowercase);
        let entity_filter = arg_str(args, "entity").map(str::to_ascii_lowercase);
        let fetch_limit = if status_filter.is_some() || entity_filter.is_some() {
            200
        } else {
            limit
        };
        let fetch_skip = if status_filter.is_some() || entity_filter.is_some() {
            0
        } else {
            skip
        };
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                fetch_skip,
                fetch_limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_security_cases", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .filter(|r| {
                if let Some(ref want_status) = status_filter {
                    let sname = related_str(r, "securityCaseStatus", "name")
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if sname != *want_status && !sname.contains(want_status) {
                        return false;
                    }
                }
                if let Some(ref needle) = entity_filter {
                    let hit = contains_ci(pg_str(r, "title").as_deref(), needle)
                        || contains_ci(pg_str(r, "description").as_deref(), needle)
                        || json_array_has_ci(pg_plain(r, "entities"), needle);
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .skip(if status_filter.is_some() || entity_filter.is_some() {
                skip as usize
            } else {
                0
            })
            .take(limit as usize)
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "caseNumber": pg_str(r, "caseNumberWithPrefix").or_else(|| pg_str(r, "caseNumber")),
                    "title": pg_str(r, "title"),
                    "description": pg_str(r, "description"),
                    "status": related_str(r, "securityCaseStatus", "name"),
                    "securityCaseStatusId": pg_str(r, "securityCaseStatusId"),
                    "priority": related_str(r, "securityCasePriority", "name"),
                    "securityCasePriorityId": pg_str(r, "securityCasePriorityId"),
                    "verdict": pg_str(r, "verdict"),
                    "source": pg_str(r, "source"),
                    "entities": pg_plain(r, "entities").cloned().unwrap_or(Value::Null),
                    "mitreTactics": pg_plain(r, "mitreTactics").cloned().unwrap_or(Value::Null),
                    "mitreTechniques": pg_plain(r, "mitreTechniques").cloned().unwrap_or(Value::Null),
                    "detectionCount": pg_i64(r, "detectionCount"),
                    "assignedToUser": related_str(r, "assignedToUser", "name"),
                    "assignedToTeam": related_str(r, "assignedToTeam", "name"),
                    "createdAt": pg_timestamp(r, "createdAt"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_security_playbooks`: lists security playbooks with trigger, enabled state,
    /// step count, steps, and run count.
    pub(super) async fn tool_query_security_playbooks(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("SecurityPlaybook")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "securityPlaybookId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        }
        if let Some(enabled) = args.get("isEnabled").and_then(Value::as_bool) {
            q.insert("isEnabled".to_string(), json!(enabled));
        }
        let sel = pg_select_cols(&[
            "_id",
            "name",
            "description",
            "isEnabled",
            "trigger",
            "detectionSource",
            "steps",
            "runCount",
            "lastRunAt",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_security_playbooks", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                let steps = pg_plain(r, "steps")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "name": pg_str(r, "name"),
                    "description": pg_str(r, "description"),
                    "isEnabled": pg_bool(r, "isEnabled").unwrap_or(false),
                    "trigger": pg_str(r, "trigger"),
                    "detectionSource": pg_str(r, "detectionSource"),
                    "stepCount": steps.len(),
                    "steps": steps,
                    "runCount": pg_i64(r, "runCount"),
                    "lastRunAt": pg_timestamp(r, "lastRunAt"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_data_stores`: filters by `dataStoreId`, `sensitivity`, `dataType`, `exposure`,
    /// `provider`, `name`, `limit`, `skip`, returning sensitivity, exposure, and findings counts.
    pub(super) async fn tool_query_data_stores(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("DataStore")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "dataStoreId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        } else {
            q.insert(
                "isArchived".to_string(),
                json!({ "_type": "EqualToOrNull", "value": false }),
            );
        }
        let sel = pg_select_cols(&[
            "_id",
            "name",
            "description",
            "kind",
            "provider",
            "environment",
            "region",
            "sensitivity",
            "exposure",
            "dataTypeIds",
            "dataCategories",
            "findingCount",
            "openIssueCount",
            "riskScore",
            "isAiData",
            "isPublicByDesign",
        ]);
        let sort = pg_sort("riskScore", "DESC");

        let sensitivity_filter = arg_str(args, "sensitivity").map(str::to_ascii_lowercase);
        let exposure_filter = arg_str(args, "exposure").map(str::to_ascii_lowercase);
        let provider_filter = arg_str(args, "provider").map(str::to_ascii_lowercase);
        let name_filter = arg_str(args, "name").map(str::to_ascii_lowercase);
        let data_type_filter = arg_str(args, "dataType").map(str::to_ascii_lowercase);

        // If dataType is specified, also look up matching DataStoreFinding store IDs.
        let mut finding_store_ids: Option<HashSet<String>> = None;
        if let Some(ref dt) = data_type_filter {
            let mut fq = Map::new();
            fq.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            let fsel = pg_select_cols(&["dataStoreId", "dataTypeId", "dataTypeName"]);
            if let Ok(findings) = service
                .find_by(
                    pg_table("DataStoreFinding")?,
                    fq,
                    Some(&fsel),
                    None,
                    0,
                    500,
                    &props,
                    false,
                )
                .await
            {
                let mut matched = HashSet::new();
                for f in &findings.rows {
                    if contains_ci(pg_str(f, "dataTypeId").as_deref(), dt)
                        || contains_ci(pg_str(f, "dataTypeName").as_deref(), dt)
                    {
                        if let Some(sid) = pg_str(f, "dataStoreId") {
                            matched.insert(sid.to_lowercase());
                        }
                    }
                }
                finding_store_ids = Some(matched);
            }
        }

        let has_mem_filter = sensitivity_filter.is_some()
            || exposure_filter.is_some()
            || provider_filter.is_some()
            || name_filter.is_some()
            || data_type_filter.is_some();
        let fetch_limit = if has_mem_filter { 250 } else { limit };
        let fetch_skip = if has_mem_filter { 0 } else { skip };

        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                fetch_skip,
                fetch_limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_data_stores", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .filter(|r| {
                if let Some(ref want) = sensitivity_filter {
                    if !contains_ci(pg_str(r, "sensitivity").as_deref(), want) {
                        return false;
                    }
                }
                if let Some(ref want) = exposure_filter {
                    if !contains_ci(pg_str(r, "exposure").as_deref(), want) {
                        return false;
                    }
                }
                if let Some(ref want) = provider_filter {
                    if !contains_ci(pg_str(r, "provider").as_deref(), want) {
                        return false;
                    }
                }
                if let Some(ref want) = name_filter {
                    if !contains_ci(pg_str(r, "name").as_deref(), want) {
                        return false;
                    }
                }
                if let Some(ref want) = data_type_filter {
                    let id_lc = pg_str(r, "_id").unwrap_or_default().to_lowercase();
                    let in_store = json_array_has_ci(pg_plain(r, "dataTypeIds"), want)
                        || json_array_has_ci(pg_plain(r, "dataCategories"), want);
                    let in_findings = finding_store_ids
                        .as_ref()
                        .is_some_and(|set| set.contains(&id_lc));
                    if !in_store && !in_findings {
                        return false;
                    }
                }
                true
            })
            .skip(if has_mem_filter { skip as usize } else { 0 })
            .take(limit as usize)
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "name": pg_str(r, "name"),
                    "description": pg_str(r, "description"),
                    "kind": pg_str(r, "kind"),
                    "provider": pg_str(r, "provider"),
                    "environment": pg_str(r, "environment"),
                    "region": pg_str(r, "region"),
                    "sensitivity": pg_str(r, "sensitivity"),
                    "exposure": pg_str(r, "exposure"),
                    "dataTypeIds": pg_plain(r, "dataTypeIds").cloned().unwrap_or(Value::Null),
                    "findingCount": pg_i64(r, "findingCount"),
                    "openIssueCount": pg_i64(r, "openIssueCount"),
                    "riskScore": pg_i64(r, "riskScore"),
                    "isAiData": pg_bool(r, "isAiData"),
                    "isPublicByDesign": pg_bool(r, "isPublicByDesign"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_data_security_issues`: filters by `dataSecurityIssueId`, `status`, `severity`,
    /// `dataStoreId`, `checkId`, `limit`, `skip`, resolving `dataStoreName` and evidence.
    pub(super) async fn tool_query_data_security_issues(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("DataSecurityIssue")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "dataSecurityIssueId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        }
        if let Some(ds_id) = arg_uuid(args, "dataStoreId") {
            q.insert("dataStoreId".to_string(), json!(ds_id.to_string()));
        }
        if let Some(check_id) = arg_str(args, "checkId") {
            q.insert("checkId".to_string(), json!(check_id));
        }
        let sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("title".to_string(), json!(true)),
            ("status".to_string(), json!(true)),
            ("severity".to_string(), json!(true)),
            ("checkId".to_string(), json!(true)),
            ("evidence".to_string(), json!(true)),
            ("riskScore".to_string(), json!(true)),
            ("dataStoreId".to_string(), json!(true)),
            ("codeFixTaskId".to_string(), json!(true)),
            ("assignedToUserId".to_string(), json!(true)),
            ("assignedToTeamId".to_string(), json!(true)),
            (
                "dataStore".to_string(),
                json!({ "_id": true, "name": true }),
            ),
            ("createdAt".to_string(), json!(true)),
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let status_filter = arg_str(args, "status").map(str::to_ascii_lowercase);
        let severity_filter = arg_str(args, "severity").map(str::to_ascii_lowercase);
        let has_mem_filter = status_filter.is_some() || severity_filter.is_some();

        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                if has_mem_filter { 0 } else { skip },
                if has_mem_filter { 250 } else { limit },
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_data_security_issues", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .filter(|r| {
                if let Some(ref want) = status_filter {
                    let got = pg_str(r, "status")
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if got != *want {
                        return false;
                    }
                }
                if let Some(ref want) = severity_filter {
                    let got = pg_str(r, "severity")
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if got != *want {
                        return false;
                    }
                }
                true
            })
            .skip(if has_mem_filter { skip as usize } else { 0 })
            .take(limit as usize)
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "title": pg_str(r, "title"),
                    "status": pg_str(r, "status"),
                    "severity": pg_str(r, "severity"),
                    "checkId": pg_str(r, "checkId"),
                    "evidence": pg_str(r, "evidence"),
                    "riskScore": pg_i64(r, "riskScore"),
                    "dataStoreId": pg_str(r, "dataStoreId"),
                    "dataStoreName": related_str(r, "dataStore", "name"),
                    "codeFixTaskId": pg_str(r, "codeFixTaskId"),
                    "assignedToUserId": pg_str(r, "assignedToUserId"),
                    "assignedToTeamId": pg_str(r, "assignedToTeamId"),
                    "createdAt": pg_timestamp(r, "createdAt"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_data_store_access`: filters by `dataStoreId`, `principal`, `externalOnly`,
    /// `limit`, `skip`, returning principal access metadata and data store name.
    pub(super) async fn tool_query_data_store_access(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("DataStoreAccess")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(ds_id) = arg_uuid(args, "dataStoreId") {
            q.insert("dataStoreId".to_string(), json!(ds_id.to_string()));
        }
        if args.get("externalOnly").and_then(Value::as_bool) == Some(true) {
            q.insert("isExternal".to_string(), json!(true));
        }
        let sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("dataStoreId".to_string(), json!(true)),
            ("principal".to_string(), json!(true)),
            ("principalName".to_string(), json!(true)),
            ("principalType".to_string(), json!(true)),
            ("accessLevel".to_string(), json!(true)),
            ("grantedVia".to_string(), json!(true)),
            ("isExternal".to_string(), json!(true)),
            ("isPublic".to_string(), json!(true)),
            ("isUnused".to_string(), json!(true)),
            ("lastUsedAt".to_string(), json!(true)),
            (
                "dataStore".to_string(),
                json!({ "_id": true, "name": true }),
            ),
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let principal_filter = arg_str(args, "principal").map(str::to_ascii_lowercase);

        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                if principal_filter.is_some() { 0 } else { skip },
                if principal_filter.is_some() {
                    250
                } else {
                    limit
                },
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_data_store_access", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .filter(|r| {
                if let Some(ref needle) = principal_filter {
                    let hit = contains_ci(pg_str(r, "principal").as_deref(), needle)
                        || contains_ci(pg_str(r, "principalName").as_deref(), needle);
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .skip(if principal_filter.is_some() {
                skip as usize
            } else {
                0
            })
            .take(limit as usize)
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "dataStoreId": pg_str(r, "dataStoreId"),
                    "dataStoreName": related_str(r, "dataStore", "name"),
                    "principal": pg_str(r, "principal"),
                    "principalName": pg_str(r, "principalName"),
                    "principalType": pg_str(r, "principalType"),
                    "accessLevel": pg_str(r, "accessLevel"),
                    "grantedVia": pg_str(r, "grantedVia"),
                    "isExternal": pg_bool(r, "isExternal").unwrap_or(false),
                    "isPublic": pg_bool(r, "isPublic").unwrap_or(false),
                    "isUnused": pg_bool(r, "isUnused").unwrap_or(false),
                    "lastUsedAt": pg_timestamp(r, "lastUsedAt"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_data_security_proposals`: filters by `which` (`pending`/`proposed`/`approved`/
    /// `rejected`/`applied`/`all`), `dataSecurityIssueId`, `limit`, `skip`.
    pub(super) async fn tool_query_data_security_proposals(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("DataSecurityAiProposal")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(issue_id) = arg_uuid(args, "dataSecurityIssueId") {
            q.insert(
                "dataSecurityIssueId".to_string(),
                json!(issue_id.to_string()),
            );
        }
        if let Some(which) = arg_str(args, "which") {
            match which.to_ascii_lowercase().as_str() {
                "pending" | "proposed" => {
                    q.insert("status".to_string(), json!("Proposed"));
                }
                "approved" => {
                    q.insert("status".to_string(), json!("Approved"));
                }
                "rejected" | "dismissed" => {
                    q.insert("status".to_string(), json!("Rejected"));
                }
                "applied" | "done" => {
                    q.insert("status".to_string(), json!("Applied"));
                }
                "all" | "" => {}
                other => {
                    q.insert("status".to_string(), json!(other));
                }
            }
        }
        let sel = pg_select_cols(&[
            "_id",
            "title",
            "status",
            "kind",
            "work",
            "safety",
            "autonomy",
            "riskScore",
            "planFingerprint",
            "dataSecurityIssueId",
            "dataStoreId",
            "createdAt",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_data_security_proposals", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "title": pg_str(r, "title"),
                    "status": pg_str(r, "status"),
                    "kind": pg_str(r, "kind"),
                    "work": pg_str(r, "work"),
                    "safety": pg_str(r, "safety"),
                    "autonomy": pg_str(r, "autonomy"),
                    "riskScore": pg_i64(r, "riskScore"),
                    "planFingerprint": pg_str(r, "planFingerprint"),
                    "dataSecurityIssueId": pg_str(r, "dataSecurityIssueId"),
                    "dataStoreId": pg_str(r, "dataStoreId"),
                    "createdAt": pg_timestamp(r, "createdAt"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_rum_applications`: filters by `rumApplicationId`, `search`/`name`, `limit`, `skip`,
    /// returning appIdentifier, SDK language, labels, and session replay flag.
    pub(super) async fn tool_query_rum_applications(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("RumApplication")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "rumApplicationId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        } else {
            q.insert(
                "isArchived".to_string(),
                json!({ "_type": "EqualToOrNull", "value": false }),
            );
        }
        let sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("name".to_string(), json!(true)),
            ("slug".to_string(), json!(true)),
            ("description".to_string(), json!(true)),
            ("appIdentifier".to_string(), json!(true)),
            ("clientType".to_string(), json!(true)),
            ("sdkLanguage".to_string(), json!(true)),
            ("isSessionReplayEnabled".to_string(), json!(true)),
            ("lastSeenAt".to_string(), json!(true)),
            ("labels".to_string(), json!({ "name": true })),
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let search_filter = arg_str(args, "search")
            .or_else(|| arg_str(args, "name"))
            .map(str::to_ascii_lowercase);
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                if search_filter.is_some() { 0 } else { skip },
                if search_filter.is_some() { 200 } else { limit },
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_rum_applications", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .filter(|r| {
                if let Some(ref needle) = search_filter {
                    let hit = contains_ci(pg_str(r, "name").as_deref(), needle)
                        || contains_ci(pg_str(r, "slug").as_deref(), needle)
                        || contains_ci(pg_str(r, "appIdentifier").as_deref(), needle);
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .skip(if search_filter.is_some() {
                skip as usize
            } else {
                0
            })
            .take(limit as usize)
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "name": pg_str(r, "name"),
                    "slug": pg_str(r, "slug"),
                    "description": pg_str(r, "description"),
                    "appIdentifier": pg_str(r, "appIdentifier"),
                    "clientType": pg_str(r, "clientType"),
                    "sdkLanguage": pg_str(r, "sdkLanguage"),
                    "isSessionReplayEnabled": pg_bool(r, "isSessionReplayEnabled"),
                    "lastSeenAt": pg_timestamp(r, "lastSeenAt"),
                    "labels": related_names(r, "labels"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `list_code_repositories`: filters by `codeRepositoryId`, `search`, `limit`, `skip`. A run
    /// whose AI rules name repositories lists those alone.
    pub(super) async fn tool_list_code_repositories(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("CodeRepository")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        let asked = arg_uuid(args, "codeRepositoryId").map(|id| id.to_string());
        let allowed = &self.code_repositories;
        if !allowed.is_every_repository {
            let mut ids = allowed.repository_ids.clone();
            ids.retain(|id| asked.as_ref().is_none_or(|asked| asked == id));
            if ids.is_empty() {
                return Ok(json_outcome(json!({ "rows": [], "count": 0 }), 0));
            }
            q.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            );
        } else if let Some(id) = asked {
            q.insert("_id".to_string(), json!(id));
        }
        let sel = pg_select_cols(&[
            "_id",
            "name",
            "repositoryHostedAt",
            "organizationName",
            "repositoryName",
            "mainBranchName",
        ]);
        let sort = pg_sort("name", "ASC");
        let search_filter = arg_str(args, "search").map(str::to_ascii_lowercase);
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                if search_filter.is_some() { 0 } else { skip },
                if search_filter.is_some() { 200 } else { limit },
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("list_code_repositories", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .filter(|r| {
                if let Some(ref needle) = search_filter {
                    let hit = contains_ci(pg_str(r, "name").as_deref(), needle)
                        || contains_ci(pg_str(r, "organizationName").as_deref(), needle)
                        || contains_ci(pg_str(r, "repositoryName").as_deref(), needle);
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .skip(if search_filter.is_some() {
                skip as usize
            } else {
                0
            })
            .take(limit as usize)
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "name": pg_str(r, "name"),
                    "repositoryHostedAt": pg_str(r, "repositoryHostedAt"),
                    "organizationName": pg_str(r, "organizationName"),
                    "repositoryName": pg_str(r, "repositoryName"),
                    "mainBranchName": pg_str(r, "mainBranchName"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_slos`: honors `sloId`, `sloStatus`, `includeArchived`, `nameSearch`, `limit`, `skip`.
    pub(super) async fn tool_query_slos_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("ServiceLevelObjective")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);
        let include_archived = args
            .get("includeArchived")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "sloId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        } else if !include_archived {
            q.insert(
                "isArchived".to_string(),
                json!({ "_type": "EqualToOrNull", "value": false }),
            );
        }
        let sel = pg_select_cols(&[
            "_id",
            "name",
            "description",
            "targetPercentage",
            "sloStatus",
            "currentSliPercentage",
            "errorBudgetRemainingPercentage",
            "currentBurnRate",
            "windowDays",
            "isArchived",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let status_filter = arg_str(args, "sloStatus").map(str::to_ascii_lowercase);
        let name_filter = arg_str(args, "nameSearch").map(str::to_ascii_lowercase);
        let has_mem_filter = status_filter.is_some() || name_filter.is_some();

        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                if has_mem_filter { 0 } else { skip },
                if has_mem_filter { 250 } else { limit },
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_slos", e))?;

        let items: Vec<Value> = found
            .rows
            .iter()
            .filter(|r| {
                if let Some(ref want) = status_filter {
                    let got = pg_str(r, "sloStatus")
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if got != *want {
                        return false;
                    }
                }
                if let Some(ref needle) = name_filter {
                    if !contains_ci(pg_str(r, "name").as_deref(), needle) {
                        return false;
                    }
                }
                true
            })
            .skip(if has_mem_filter { skip as usize } else { 0 })
            .take(limit as usize)
            .map(|r| {
                let status = pg_str(r, "sloStatus");
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "name": pg_str(r, "name"),
                    "description": pg_str(r, "description"),
                    "status": status,
                    "sloStatus": status,
                    "targetPercentage": pg_f64(r, "targetPercentage"),
                    "currentSliPercentage": pg_f64(r, "currentSliPercentage"),
                    "errorBudgetRemainingPercentage": pg_f64(r, "errorBudgetRemainingPercentage"),
                    "currentBurnRate": pg_f64(r, "currentBurnRate"),
                    "windowDays": pg_i64(r, "windowDays"),
                    "isArchived": pg_bool(r, "isArchived").unwrap_or(false),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "slos": items, "count": n }), n))
    }

    /// `query_ai_insights`: honors `insightId`, `serviceId`, `status`, `lookbackDays`, `limit`, `skip`.
    pub(super) async fn tool_query_ai_insights_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("AIInsight")?;
        let limit = u32::try_from(arg_limit(args, 20, 100)).unwrap_or(20);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "insightId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        }
        if let Some(svc_id) = arg_uuid(args, "serviceId") {
            q.insert("telemetryServiceId".to_string(), json!(svc_id.to_string()));
        }
        if let Some(days) = args
            .get("lookbackDays")
            .and_then(Value::as_f64)
            .filter(|d| d.is_finite() && *d > 0.0)
        {
            let clamped = days.clamp(0.1, 365.0);
            let since = Utc::now() - ChronoDuration::seconds((clamped * 86_400.0) as i64);
            q.insert(
                "createdAt".to_string(),
                json!({ "_type": "GreaterThanOrEqual", "value": since.to_rfc3339() }),
            );
        }
        let sel = pg_select_cols(&[
            "_id",
            "title",
            "insightType",
            "status",
            "severity",
            "serviceName",
            "telemetryServiceId",
            "triageSummaryMarkdown",
            "detailMarkdown",
            "occurrenceCount",
            "createdAt",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let status_filter = arg_str(args, "status").map(str::to_ascii_lowercase);
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                if status_filter.is_some() { 0 } else { skip },
                if status_filter.is_some() { 250 } else { limit },
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_ai_insights", e))?;

        let items: Vec<Value> = found
            .rows
            .iter()
            .filter(|r| {
                if let Some(ref want) = status_filter {
                    let got = pg_str(r, "status")
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if got != *want {
                        return false;
                    }
                }
                true
            })
            .skip(if status_filter.is_some() {
                skip as usize
            } else {
                0
            })
            .take(limit as usize)
            .map(|r| {
                let triage_summary = pg_str(r, "triageSummaryMarkdown");
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "title": pg_str(r, "title"),
                    "insightType": pg_str(r, "insightType"),
                    "status": pg_str(r, "status"),
                    "severity": pg_str(r, "severity"),
                    "serviceName": pg_str(r, "serviceName"),
                    "serviceId": pg_str(r, "telemetryServiceId"),
                    "occurrenceCount": pg_i64(r, "occurrenceCount"),
                    "summary": triage_summary,
                    "triageSummaryMarkdown": triage_summary,
                    "detailMarkdown": pg_str(r, "detailMarkdown"),
                    "createdAt": pg_timestamp(r, "createdAt"),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "insights": items, "count": n }), n))
    }

    /// `top_exceptions`: honors `lastSeenWithinHours`, `includeResolved`, `serviceId`, `limit`, `skip`.
    pub(super) async fn tool_top_exceptions_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("TelemetryException")?;
        let limit = u32::try_from(arg_limit(args, 20, 100)).unwrap_or(20);
        let skip = arg_skip(args);
        let include_resolved = args
            .get("includeResolved")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if !include_resolved {
            q.insert(
                "isResolved".to_string(),
                json!({ "_type": "EqualToOrNull", "value": false }),
            );
        }
        if let Some(svc_id) = arg_uuid(args, "serviceId") {
            q.insert("primaryEntityId".to_string(), json!(svc_id.to_string()));
        }
        if let Some(hours) = args
            .get("lastSeenWithinHours")
            .and_then(Value::as_f64)
            .filter(|h| h.is_finite() && *h > 0.0)
        {
            let clamped = hours.clamp(0.05, 24.0 * 90.0);
            let since = Utc::now() - ChronoDuration::seconds((clamped * 3600.0) as i64);
            q.insert(
                "lastSeenAt".to_string(),
                json!({ "_type": "GreaterThanOrEqual", "value": since.to_rfc3339() }),
            );
        }
        let sel = pg_select_cols(&[
            "_id",
            "primaryEntityId",
            "exceptionType",
            "message",
            "occuranceCount",
            "firstSeenAt",
            "lastSeenAt",
            "isResolved",
        ]);
        let sort = Map::from_iter([
            ("occuranceCount".to_string(), json!("DESC")),
            ("lastSeenAt".to_string(), json!("DESC")),
        ]);
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("top_exceptions", e))?;

        let items: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "serviceId": pg_str(r, "primaryEntityId"),
                    "exceptionType": pg_str(r, "exceptionType"),
                    "message": pg_str(r, "message"),
                    "occurrenceCount": pg_i64(r, "occuranceCount"),
                    "isResolved": pg_bool(r, "isResolved"),
                    "firstSeenAt": pg_timestamp(r, "firstSeenAt"),
                    "lastSeenAt": pg_timestamp(r, "lastSeenAt"),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "exceptions": items, "count": n }), n))
    }

    /// `query_telemetry_resources`: honors `resourceType`, `resourceId`, `search`,
    /// `includeArchived`, `limit`, `skip` across all 16 infrastructure resource tables.
    pub(super) async fn tool_query_telemetry_resources_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let limit = arg_limit(args, 25, 100) as usize;
        let skip = arg_skip(args) as usize;
        let resource_type = arg_str(args, "resourceType").unwrap_or("");
        let resource_id = arg_uuid(args, "resourceId");
        let search_filter = arg_str(args, "search").map(str::to_ascii_lowercase);
        let include_archived = args
            .get("includeArchived")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let tables: &[(&str, &str)] = &[
            ("Host", "Host"),
            ("KubernetesCluster", "KubernetesCluster"),
            ("DockerHost", "DockerHost"),
            ("PodmanHost", "PodmanHost"),
            ("DockerSwarmCluster", "DockerSwarmCluster"),
            ("ProxmoxCluster", "ProxmoxCluster"),
            ("VMwareVCenter", "VMwareVCenter"),
            ("CephCluster", "CephCluster"),
            ("OpenStackCloud", "OpenStackCloud"),
            ("XcpNgPool", "XcpNgPool"),
            ("DatabaseServer", "DatabaseServer"),
            ("CloudResource", "CloudResource"),
            ("NetworkDevice", "NetworkDevice"),
            ("StorageArray", "StorageArray"),
            ("ServerlessFunction", "ServerlessFunction"),
            ("IoTFleet", "IoTFleet"),
        ];
        let mut results: Vec<Value> = Vec::new();
        let sort = pg_sort("createdAt", "DESC");

        for &(kind, table_name) in tables {
            if !resource_type.is_empty() && !kind.eq_ignore_ascii_case(resource_type) {
                continue;
            }
            let Some(table) = ou_db_pg::find_table(table_name) else {
                continue;
            };
            let has_archived_col = table.find_column("isArchived").is_some();
            let mut sel_cols = vec!["_id", "name"];
            if has_archived_col {
                sel_cols.push("isArchived");
            }
            let select = pg_select_cols(&sel_cols);
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            if let Some(rid) = resource_id {
                query.insert("_id".to_string(), json!(rid.to_string()));
            }
            if has_archived_col && !include_archived && resource_id.is_none() {
                query.insert(
                    "isArchived".to_string(),
                    json!({ "_type": "EqualToOrNull", "value": false }),
                );
            }
            match service
                .find_by(
                    table,
                    query,
                    Some(&select),
                    Some(&sort),
                    0,
                    200,
                    &props,
                    false,
                )
                .await
            {
                Ok(found) => {
                    for r in &found.rows {
                        if let Some(ref needle) = search_filter {
                            if !contains_ci(pg_str(r, "name").as_deref(), needle) {
                                continue;
                            }
                        }
                        results.push(json!({
                            "resourceType": kind,
                            "id": pg_str(r, "_id").unwrap_or_default(),
                            "name": pg_str(r, "name"),
                            "isArchived": pg_bool(r, "isArchived").unwrap_or(false),
                        }));
                    }
                }
                Err(err) if is_rbac_refusal(&err) && resource_type.is_empty() => continue,
                Err(err) => return Err(format_db_error(table_name, err)),
            }
        }

        let paged: Vec<Value> = results.into_iter().skip(skip).take(limit).collect();
        let n = paged.len();
        Ok(json_outcome(json!({ "resources": paged, "count": n }), n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_array_and_case_insensitive_helpers_match_reliably() {
        assert!(contains_ci(Some("Production API"), "prod"));
        assert!(!contains_ci(None, "prod"));
        assert!(json_array_has_ci(Some(&json!(["email", "ssn"])), "SSN"));
        assert!(!json_array_has_ci(Some(&json!(["email"])), "credit_card"));
        assert_eq!(arg_skip(&json!({ "skip": 10 })), 10);
        assert_eq!(arg_skip(&json!({ "skip": 9999 })), 500);
        assert_eq!(arg_skip(&json!({})), 0);

        assert!(json_array_has_ci(Some(&json!("contains-SSN-here")), "ssn"));
        assert!(json_array_has_ci(Some(&json!(42)), "42"));
        assert!(json_array_has_ci(Some(&json!([100, 200])), "200"));
        assert!(!json_array_has_ci(None, "ssn"));

        let row = json!({
            "owner": { "email": { "_type": "Email", "value": "sec@acme.io" }, "name": "Sec" },
            "labels": [{ "name": "PCI" }, { "name": " " }]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            related_str(&row, "owner", "email").as_deref(),
            Some("sec@acme.io")
        );
        assert_eq!(related_str(&row, "owner", "name").as_deref(), Some("Sec"));
        assert_eq!(related_names(&row, "labels"), vec!["PCI"]);
    }
}
