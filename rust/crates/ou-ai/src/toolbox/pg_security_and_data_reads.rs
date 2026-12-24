//! The Node/MCP-parity Code Repository read of [`PgClickHouseToolExecutor`] (`#16581`), made via
//! [`PgClickHouseToolExecutor::pg_reader`]: full viewer RBAC, schema-advertised filters and
//! pagination (`skip`/`limit`).

use serde_json::{json, Map, Value};

use super::action_tools::{format_db_error, pg_table};
use super::pg_viewer_reads::{pg_select_cols, pg_sort, pg_str};
use super::*;
use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::read_widgets::shown::figure;
use crate::setup_actions::words::Sentence;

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

impl PgClickHouseToolExecutor {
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
        let source = Sentence::of(
            "Connected code repositories ({{count}})",
            vec![("count", figure(n))],
        );
        Ok(ToolExecutionOutcome {
            details: Some(ReadDetails::of(source, None)),
            ..json_outcome(json!({ "rows": rows, "count": n }), n)
        })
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
    }
}
