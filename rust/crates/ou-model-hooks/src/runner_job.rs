//! Hooks for `RunnerJob` (Node's `RunnerJobService`).
//!
//! - On read and count: enforces private-record and AI-run read filtering for non-root,
//!   non-master-admin callers when `runbookExecutionId`, `autoRemediationSuggestionId`, or `aiRunId`
//!   reference private incidents/alerts the caller cannot read or another user's private AI chat
//!   run.
//! - On create success: publishes a `runner-job:pending` Valkey hint for the target scope
//!   (`global`, `runner:<id>`, `k8s-agent:<id>`, `resource-agent:<id>`).

use crate::deps::HookCache;
use crate::js;
use crate::runner::notify_runner_job_pending;
use async_trait::async_trait;
use ou_db_pg::record_privacy::should_bypass_record_privacy;
use ou_db_pg::{
    CountBy, DbError, FindBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnFind, PgRow,
    ScopePredicate, UserType,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Model hooks for `RunnerJob`.
#[derive(Clone, Default)]
pub struct RunnerJobHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for RunnerJobHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerJobHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl RunnerJobHooks {
    /// Creates `RunnerJobHooks` with an optional Valkey `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }
}

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn opt_id(row: &PgRow, col: &str) -> Option<String> {
    row.get(col)
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
}

fn caller_person_id(props: &InteractionProps) -> Option<String> {
    if props.user_type == UserType::Api
        || props.api_key_id.is_some()
        || props.api_key_name.is_some()
    {
        return None;
    }
    props
        .user_id
        .as_deref()
        .map(js::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
}

async fn load_rows_by_ids(
    ctx: HookContext<'_>,
    table_name: &str,
    ids: &BTreeSet<String>,
    select_cols: &[&str],
) -> Result<HashMap<String, PgRow>, DbError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let Some(table) = find_pg_table(table_name) else {
        return Ok(HashMap::new());
    };
    let id_vec: Vec<String> = ids.iter().cloned().collect();
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": id_vec }),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    for col in select_cols {
        select.insert((*col).to_string(), Value::Bool(true));
    }
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            ou_wire::LIMIT_MAX,
            &root_no_hooks(),
            false,
        )
        .await?;
    let mut map = HashMap::with_capacity(found.rows.len());
    for row in found.rows {
        if let Some(id) = opt_id(&row, "_id") {
            map.insert(id, row);
        }
    }
    Ok(map)
}

async fn load_accepted_team_ids(
    ctx: HookContext<'_>,
    user_id: &str,
) -> Result<Vec<String>, DbError> {
    let Some(team_member_table) = find_pg_table("TeamMember") else {
        return Ok(Vec::new());
    };
    let mut query = Map::new();
    query.insert("userId".to_string(), Value::String(user_id.to_string()));
    query.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
    let select = Map::from_iter([("teamId".to_string(), Value::Bool(true))]);
    let found = ctx
        .service
        .find_by(
            team_member_table,
            query,
            Some(&select),
            None,
            0,
            ou_wire::LIMIT_MAX,
            &root_no_hooks(),
            false,
        )
        .await?;
    let mut teams = BTreeSet::new();
    for row in &found.rows {
        if let Some(tid) = opt_id(row, "teamId") {
            teams.insert(tid);
        }
    }
    Ok(teams.into_iter().collect())
}

#[derive(Debug, Clone, Copy)]
struct PrivateRecordTables {
    record: &'static str,
    owner_user: &'static str,
    owner_team: &'static str,
    fk_column: &'static str,
}

const PRIVATE_INCIDENT_TABLES: PrivateRecordTables = PrivateRecordTables {
    record: "Incident",
    owner_user: "IncidentOwnerUser",
    owner_team: "IncidentOwnerTeam",
    fk_column: "incidentId",
};

const PRIVATE_ALERT_TABLES: PrivateRecordTables = PrivateRecordTables {
    record: "Alert",
    owner_user: "AlertOwnerUser",
    owner_team: "AlertOwnerTeam",
    fk_column: "alertId",
};

/// Returns the subset of `record_ids` in `tables.record` (`Incident` or `Alert`) that have
/// `isPrivate = true` and are NOT owned by `caller_user_id` directly or through an accepted team.
async fn find_unseen_private_records(
    ctx: HookContext<'_>,
    tables: PrivateRecordTables,
    record_ids: &BTreeSet<String>,
    caller_user_id: Option<&str>,
    accepted_team_ids: Option<&[String]>,
) -> Result<HashSet<String>, DbError> {
    if record_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let Some(table) = find_pg_table(tables.record) else {
        return Ok(HashSet::new());
    };
    let id_vec: Vec<String> = record_ids.iter().cloned().collect();
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": id_vec }),
    );
    query.insert("isPrivate".to_string(), Value::Bool(true));
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            ou_wire::LIMIT_MAX,
            &root_no_hooks(),
            false,
        )
        .await?;

    let mut private_ids: HashSet<String> =
        found.rows.iter().filter_map(|r| opt_id(r, "_id")).collect();
    if private_ids.is_empty() {
        return Ok(private_ids);
    }

    let Some(uid) = caller_user_id else {
        // Anonymous or API key callers cannot read any private record.
        return Ok(private_ids);
    };

    let private_vec: Vec<String> = private_ids.iter().cloned().collect();

    if let Some(ou_table) = find_pg_table(tables.owner_user) {
        let mut q = Map::new();
        q.insert(
            tables.fk_column.to_string(),
            json!({ "_type": "Includes", "value": private_vec }),
        );
        q.insert("userId".to_string(), Value::String(uid.to_string()));
        let sel = Map::from_iter([(tables.fk_column.to_string(), Value::Bool(true))]);
        let owners = ctx
            .service
            .find_by(
                ou_table,
                q,
                Some(&sel),
                None,
                0,
                ou_wire::LIMIT_MAX,
                &root_no_hooks(),
                false,
            )
            .await?;
        for row in &owners.rows {
            if let Some(id) = opt_id(row, tables.fk_column) {
                private_ids.remove(&id);
            }
        }
    }

    if private_ids.is_empty() {
        return Ok(private_ids);
    }

    if let (Some(ot_table), Some(teams)) = (find_pg_table(tables.owner_team), accepted_team_ids) {
        if !teams.is_empty() {
            let remaining: Vec<String> = private_ids.iter().cloned().collect();
            let mut q = Map::new();
            q.insert(
                tables.fk_column.to_string(),
                json!({ "_type": "Includes", "value": remaining }),
            );
            q.insert(
                "teamId".to_string(),
                json!({ "_type": "Includes", "value": teams }),
            );
            let sel = Map::from_iter([(tables.fk_column.to_string(), Value::Bool(true))]);
            let owners = ctx
                .service
                .find_by(
                    ot_table,
                    q,
                    Some(&sel),
                    None,
                    0,
                    ou_wire::LIMIT_MAX,
                    &root_no_hooks(),
                    false,
                )
                .await?;
            for row in &owners.rows {
                if let Some(id) = opt_id(row, tables.fk_column) {
                    private_ids.remove(&id);
                }
            }
        }
    }

    Ok(private_ids)
}

fn extract_single_id_filter(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_ascii_lowercase()),
        Value::Object(map) => {
            let tag = map.get("_type").and_then(Value::as_str)?;
            if tag == "ObjectID" || tag == "EqualTo" {
                map.get("value")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn apply_hidden_ids(
    query: &mut Map<String, Value>,
    narrowed_by: &mut Vec<ScopePredicate>,
    hidden_ids: &[String],
) {
    if hidden_ids.is_empty() {
        return;
    }
    let hidden_set: HashSet<&str> = hidden_ids.iter().map(String::as_str).collect();

    if let Some(existing_id) = query.get("_id").cloned() {
        if let Some(single) = extract_single_id_filter(&existing_id) {
            if hidden_set.contains(single.as_str()) {
                narrowed_by.push(ScopePredicate::False);
            }
            return;
        }

        if let Some(map) = existing_id.as_object() {
            if map.get("_type").and_then(Value::as_str) == Some("Includes") {
                if let Some(arr) = map.get("value").and_then(Value::as_array) {
                    let filtered: Vec<Value> = arr
                        .iter()
                        .filter(|v| {
                            v.as_str()
                                .map(|s| s.trim().to_ascii_lowercase())
                                .is_none_or(|id| !hidden_set.contains(id.as_str()))
                        })
                        .cloned()
                        .collect();
                    if filtered.is_empty() {
                        narrowed_by.push(ScopePredicate::False);
                    } else {
                        query.insert(
                            "_id".to_string(),
                            json!({ "_type": "Includes", "value": filtered }),
                        );
                    }
                    return;
                }
            }
        }

        // Preserve any arbitrary `_id` filter alongside `IncludesNone` via `filterGroups`.
        query.remove("_id");
        let existing_groups = query.remove("filterGroups");
        let mut groups = vec![
            json!({ "_id": existing_id }),
            json!({ "_id": { "_type": "IncludesNone", "value": hidden_ids } }),
        ];
        if let Some(prev) = existing_groups {
            groups.push(json!({ "filterGroups": prev }));
        }
        query.insert(
            "filterGroups".to_string(),
            json!({ "match": "AllOf", "groups": groups }),
        );
    } else {
        query.insert(
            "_id".to_string(),
            json!({ "_type": "IncludesNone", "value": hidden_ids }),
        );
    }
}

async fn narrow_runner_job_query(
    ctx: HookContext<'_>,
    query: &mut Map<String, Value>,
    narrowed_by: &mut Vec<ScopePredicate>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }

    let mut candidate_query = Map::new();
    if let Some(tid) = props.normalized_tenant_id() {
        candidate_query.insert("projectId".to_string(), Value::String(tid));
    } else if let Some(pid) = query.get("projectId").cloned() {
        candidate_query.insert("projectId".to_string(), pid);
    }

    let candidate_select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("runbookExecutionId".to_string(), Value::Bool(true)),
        ("autoRemediationSuggestionId".to_string(), Value::Bool(true)),
        ("aiRunId".to_string(), Value::Bool(true)),
    ]);

    let candidates = ctx
        .service
        .find_by(
            ctx.table,
            candidate_query,
            Some(&candidate_select),
            None,
            0,
            ou_wire::LIMIT_MAX,
            &root_no_hooks(),
            false,
        )
        .await?;

    let mut exec_ids = BTreeSet::new();
    let mut suggestion_ids = BTreeSet::new();
    let mut ai_run_ids = BTreeSet::new();

    for row in &candidates.rows {
        if let Some(id) = opt_id(row, "runbookExecutionId") {
            exec_ids.insert(id);
        }
        if let Some(id) = opt_id(row, "autoRemediationSuggestionId") {
            suggestion_ids.insert(id);
        }
        if let Some(id) = opt_id(row, "aiRunId") {
            ai_run_ids.insert(id);
        }
    }

    if exec_ids.is_empty() && suggestion_ids.is_empty() && ai_run_ids.is_empty() {
        return Ok(());
    }

    let executions = load_rows_by_ids(
        ctx,
        "RunbookExecution",
        &exec_ids,
        &["incidentId", "alertId"],
    )
    .await?;
    let ai_runs = load_rows_by_ids(
        ctx,
        "AIRun",
        &ai_run_ids,
        &[
            "runType",
            "userId",
            "triggeredByIncidentId",
            "triggeredByAlertId",
            "triggeredByAutoRemediationSuggestionId",
        ],
    )
    .await?;

    // Include suggestions referenced indirectly through AIRun.
    for run in ai_runs.values() {
        if let Some(sid) = opt_id(run, "triggeredByAutoRemediationSuggestionId") {
            suggestion_ids.insert(sid);
        }
    }
    let suggestions = load_rows_by_ids(
        ctx,
        "AutoRemediationSuggestion",
        &suggestion_ids,
        &["incidentId", "alertId"],
    )
    .await?;

    let bypass_privacy = should_bypass_record_privacy(props);
    let caller_uid = caller_person_id(props);

    let (unseen_incidents, unseen_alerts) = if bypass_privacy {
        (HashSet::new(), HashSet::new())
    } else {
        let mut incident_ids = BTreeSet::new();
        let mut alert_ids = BTreeSet::new();

        for row in executions.values().chain(suggestions.values()) {
            if let Some(iid) = opt_id(row, "incidentId") {
                incident_ids.insert(iid);
            }
            if let Some(aid) = opt_id(row, "alertId") {
                alert_ids.insert(aid);
            }
        }
        for run in ai_runs.values() {
            if let Some(iid) = opt_id(run, "triggeredByIncidentId") {
                incident_ids.insert(iid);
            }
            if let Some(aid) = opt_id(run, "triggeredByAlertId") {
                alert_ids.insert(aid);
            }
        }

        let accepted_teams = match caller_uid.as_deref() {
            Some(uid) if !incident_ids.is_empty() || !alert_ids.is_empty() => {
                Some(load_accepted_team_ids(ctx, uid).await?)
            }
            _ => None,
        };

        let unseen_inc = find_unseen_private_records(
            ctx,
            PRIVATE_INCIDENT_TABLES,
            &incident_ids,
            caller_uid.as_deref(),
            accepted_teams.as_deref(),
        )
        .await?;
        let unseen_alt = find_unseen_private_records(
            ctx,
            PRIVATE_ALERT_TABLES,
            &alert_ids,
            caller_uid.as_deref(),
            accepted_teams.as_deref(),
        )
        .await?;

        (unseen_inc, unseen_alt)
    };

    let row_has_unseen_record = |row: &PgRow, inc_col: &str, alt_col: &str| -> bool {
        if let Some(iid) = opt_id(row, inc_col) {
            if unseen_incidents.contains(&iid) {
                return true;
            }
        }
        if let Some(aid) = opt_id(row, alt_col) {
            if unseen_alerts.contains(&aid) {
                return true;
            }
        }
        false
    };

    let mut hidden_job_ids: Vec<String> = Vec::new();

    for job in &candidates.rows {
        let Some(job_id) = opt_id(job, "_id") else {
            continue;
        };
        let mut hidden = false;

        if let Some(exec_id) = opt_id(job, "runbookExecutionId") {
            if let Some(exec_row) = executions.get(&exec_id) {
                if row_has_unseen_record(exec_row, "incidentId", "alertId") {
                    hidden = true;
                }
            }
        }

        if !hidden {
            if let Some(sug_id) = opt_id(job, "autoRemediationSuggestionId") {
                if let Some(sug_row) = suggestions.get(&sug_id) {
                    if row_has_unseen_record(sug_row, "incidentId", "alertId") {
                        hidden = true;
                    }
                }
            }
        }

        if !hidden {
            if let Some(run_id) = opt_id(job, "aiRunId") {
                if let Some(run_row) = ai_runs.get(&run_id) {
                    let is_chat = run_row
                        .get("runType")
                        .and_then(Value::as_str)
                        .is_some_and(|rt| rt == "Chat");
                    if is_chat {
                        if let Some(owner_uid) = opt_id(run_row, "userId") {
                            let is_owner =
                                caller_uid.as_deref().is_some_and(|uid| uid == owner_uid);
                            if !is_owner {
                                hidden = true;
                            }
                        }
                    }

                    if !hidden
                        && row_has_unseen_record(
                            run_row,
                            "triggeredByIncidentId",
                            "triggeredByAlertId",
                        )
                    {
                        hidden = true;
                    }

                    if !hidden {
                        if let Some(sug_id) =
                            opt_id(run_row, "triggeredByAutoRemediationSuggestionId")
                        {
                            if let Some(sug_row) = suggestions.get(&sug_id) {
                                if row_has_unseen_record(sug_row, "incidentId", "alertId") {
                                    hidden = true;
                                }
                            }
                        }
                    }
                }
            }
        }

        if hidden {
            hidden_job_ids.push(job_id);
        }
    }

    apply_hidden_ids(query, narrowed_by, &hidden_job_ids);
    Ok(())
}

#[async_trait]
impl ModelHooks for RunnerJobHooks {
    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let props = find_by.props.clone();
        narrow_runner_job_query(ctx, &mut find_by.query, &mut find_by.narrowed_by, &props).await?;
        Ok(OnFind::new(find_by))
    }

    async fn on_before_count(
        &self,
        ctx: HookContext<'_>,
        mut count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        let props = count_by.props.clone();
        narrow_runner_job_query(ctx, &mut count_by.query, &mut count_by.narrowed_by, &props)
            .await?;
        Ok(count_by)
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(cache) = self.cache.as_deref() {
            if created
                .get("runsOnGlobalRunner")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                notify_runner_job_pending(cache, "global").await;
            }
            if let Some(id) = opt_id(&created, "targetAgentId") {
                notify_runner_job_pending(cache, &format!("runner:{id}")).await;
            }
            if let Some(id) = opt_id(&created, "targetKubernetesAiAgentId") {
                notify_runner_job_pending(cache, &format!("k8s-agent:{id}")).await;
            }
            if let Some(id) = opt_id(&created, "targetResourceAiAgentId") {
                notify_runner_job_pending(cache, &format!("resource-agent:{id}")).await;
            }
        }
        Ok(created)
    }
}
