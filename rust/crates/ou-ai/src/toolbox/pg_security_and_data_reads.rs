//! Node/MCP-parity RUM, Code Repository and Telemetry Resource PostgreSQL read tools on
//! [`PgClickHouseToolExecutor`] (`#16581`).
//!
//! Every tool executes via [`PgClickHouseToolExecutor::pg_reader`], applying full viewer RBAC,
//! schema-advertised filters, pagination (`skip`/`limit`), and child/relation enrichment.

use ou_db_pg::PgRow;
use serde_json::{json, Map, Value};

use super::action_tools::{format_db_error, pg_table};
use super::pg_viewer_reads::{
    is_rbac_refusal, pg_bool, pg_select_cols, pg_sort, pg_str, pg_timestamp,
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

impl PgClickHouseToolExecutor {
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
    fn a_name_is_found_in_any_case_and_a_skip_is_held_to_its_bounds() {
        assert!(contains_ci(Some("Production API"), "prod"));
        assert!(!contains_ci(None, "prod"));
        assert_eq!(arg_skip(&json!({ "skip": 10 })), 10);
        assert_eq!(arg_skip(&json!({ "skip": 9999 })), 500);
        assert_eq!(arg_skip(&json!({})), 0);

        let row = json!({ "labels": [{ "name": "PCI" }, { "name": " " }] })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(related_names(&row, "labels"), vec!["PCI"]);
    }
}
