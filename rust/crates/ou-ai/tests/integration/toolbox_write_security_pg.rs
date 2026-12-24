//! Live PostgreSQL integration tests for `#16081`:
//! verifying that every write tool in `PgClickHouseToolExecutor` routes through `PgService`
//! under the caller's `InteractionProps` (firing model hooks, enforcing RBAC, refusing unwired
//! writers, and blocking cross-tenant IDORs).

use async_trait::async_trait;
use ou_ai::toolbox::{PgClickHouseToolExecutor, ToolCallerContext, TOOL_CREATES_NOT_WIRED_MESSAGE};
use ou_ai::ObservabilityToolExecutor;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct RecordingHook {
    table: &'static str,
    events: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl ModelHooks for RecordingHook {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.table == "OnCallDutyPolicyExecutionLog" {
            // Production `RunHooks::on_before_create` fills server-owned `status` & `statusMessage`
            // after `PgService` strips caller-supplied values for non-root requests.
            create_by
                .data
                .entry("status".to_string())
                .or_insert_with(|| json!("Scheduled"));
            create_by
                .data
                .entry("statusMessage".to_string())
                .or_insert_with(|| json!("Paged via OneUptime AI tool."));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.events.lock().push(format!("create:{}", self.table));
        Ok(created)
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.events.lock().push(format!("update:{}", self.table));
        Ok(())
    }
}

fn props_with_permissions(
    project_id: Uuid,
    user_id: Uuid,
    permissions: &[&str],
) -> InteractionProps {
    let rows = permissions.iter().map(|p| UserPermission::allow(*p));
    props_with_rows(project_id, user_id, rows.collect())
}

fn props_with_rows(
    project_id: Uuid,
    user_id: Uuid,
    permissions: Vec<UserPermission>,
) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        user_tenant_access_permission: HashMap::from([(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    }
}

fn caller_ctx(project_id: Uuid, user_id: Uuid) -> ToolCallerContext {
    ToolCallerContext {
        project_id,
        user_id: Some(user_id),
        ai_run_id: None,
        allow_mutations: true,
        shared_report_of: None,
    }
}

fn args_map(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

struct SeededTenant {
    project_id: Uuid,
    user_id: Uuid,
    inc_state_created: Uuid,
    inc_state_ack: Uuid,
    inc_state_resolved: Uuid,
    inc_sev_low: Uuid,
    inc_sev_high: Uuid,
    alert_state_created: Uuid,
    alert_state_ack: Uuid,
    alert_state_resolved: Uuid,
    alert_sev: Uuid,
    incident_id: Uuid,
    private_incident_id: Uuid,
    alert_id: Uuid,
    runbook_id: Uuid,
    policy_id: Uuid,
    archived_policy_id: Uuid,
    security_case_id: Uuid,
}

async fn seed_tenant(pool: &PgPool, tag: &str) -> Result<SeededTenant, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let inc_state_created = Uuid::new_v4();
    let inc_state_ack = Uuid::new_v4();
    let inc_state_resolved = Uuid::new_v4();
    let inc_sev_low = Uuid::new_v4();
    let inc_sev_high = Uuid::new_v4();
    let alert_state_created = Uuid::new_v4();
    let alert_state_ack = Uuid::new_v4();
    let alert_state_resolved = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let private_incident_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let archived_policy_id = Uuid::new_v4();
    let security_case_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "User" ("_id", name, email, slug, version)
           VALUES ($1, $2, $3, $4, 1)"#,
    )
    .bind(user_id)
    .bind(format!("User {tag}"))
    .bind(format!("user-{tag}-{user_id}@example.test"))
    .bind(format!("user-{tag}-{user_id}"))
    .execute(pool)
    .await?;

    sqlx::query(r#"INSERT INTO "Project" ("_id", name, slug, version) VALUES ($1, $2, $3, 1)"#)
        .bind(project_id)
        .bind(format!("Project {tag}"))
        .bind(format!("proj-{tag}-{project_id}"))
        .execute(pool)
        .await?;

    for (id, name, order, created, ack, resolved) in [
        (inc_state_created, "Created", 1_i16, true, false, false),
        (inc_state_ack, "Acknowledged", 2_i16, false, true, false),
        (inc_state_resolved, "Resolved", 3_i16, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived")
               VALUES ($1, 1, $2, $3, $4, '#dc2626', $5, $6, $7, $8, FALSE)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{tag}-{id}"))
        .bind(order)
        .bind(created)
        .bind(ack)
        .bind(resolved)
        .execute(pool)
        .await?;
    }

    for (id, name, order) in [(inc_sev_low, "SEV2", 1_i16), (inc_sev_high, "SEV1", 2_i16)] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, FALSE)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("isev-{tag}-{id}"))
        .bind(order)
        .execute(pool)
        .await?;
    }

    for (id, name, order, created, ack, resolved) in [
        (alert_state_created, "Created", 1_i16, true, false, false),
        (alert_state_ack, "Acknowledged", 2_i16, false, true, false),
        (alert_state_resolved, "Resolved", 3_i16, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived")
               VALUES ($1, 1, $2, $3, '#f59e0b', $4, $5, $6, $7, FALSE)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order)
        .bind(created)
        .bind(ack)
        .bind(resolved)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'Critical', $3, '#ef4444', 1, FALSE)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{tag}-{alert_sev}"))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, description, slug, "currentIncidentStateId", "incidentSeverityId", "isPrivate", "declaredAt")
           VALUES ($1, 1, $2, $3, 'desc', $4, $5, $6, FALSE, NOW()),
                  ($7, 1, $2, $8, 'secret', $9, $5, $6, TRUE, NOW())"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("Public Incident {tag}"))
    .bind(format!("inc-{tag}-{incident_id}"))
    .bind(inc_state_created)
    .bind(inc_sev_low)
    .bind(private_incident_id)
    .bind(format!("Private Incident {tag}"))
    .bind(format!("priv-inc-{tag}-{private_incident_id}"))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", version, "projectId", title, description, "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, $3, 'alert desc', $4, $5)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(format!("Alert {tag}"))
    .bind(alert_state_created)
    .bind(alert_sev)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", version, "projectId", name, slug, "isEnabled", steps)
           VALUES ($1, 1, $2, $3, $4, TRUE, '[{"order":1,"title":"Step 1"}]'::jsonb)"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .bind(format!("Runbook {tag}"))
    .bind(format!("rb-{tag}-{runbook_id}"))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug, "isArchived")
           VALUES ($1, 1, $2, $3, $4, FALSE),
                  ($5, 1, $2, $6, $7, TRUE)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("Active Policy {tag}"))
    .bind(format!("pol-{tag}-{policy_id}"))
    .bind(archived_policy_id)
    .bind(format!("Archived Policy {tag}"))
    .bind(format!("arch-pol-{tag}-{archived_policy_id}"))
    .execute(pool)
    .await?;

    let sec_status_id = Uuid::new_v4();
    let sec_prio_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'Open', $3, '#dc2626', 1)"#,
    )
    .bind(sec_status_id)
    .bind(project_id)
    .bind(format!("scs-{tag}-{sec_status_id}"))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'High', $3, '#ef4444', 1)"#,
    )
    .bind(sec_prio_id)
    .bind(project_id)
    .bind(format!("scp-{tag}-{sec_prio_id}"))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", version, "projectId", title, "securityCaseStatusId", "securityCasePriorityId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(security_case_id)
    .bind(project_id)
    .bind(format!("Sec Case {tag}"))
    .bind(sec_status_id)
    .bind(sec_prio_id)
    .execute(pool)
    .await?;

    Ok(SeededTenant {
        project_id,
        user_id,
        inc_state_created,
        inc_state_ack,
        inc_state_resolved,
        inc_sev_low,
        inc_sev_high,
        alert_state_created,
        alert_state_ack,
        alert_state_resolved,
        alert_sev,
        incident_id,
        private_incident_id,
        alert_id,
        runbook_id,
        policy_id,
        archived_policy_id,
        security_case_id,
    })
}

type HookedService = (Arc<PgService>, Arc<Mutex<Vec<String>>>);

fn build_hooked_service(pool: &PgPool) -> Result<HookedService, Box<dyn std::error::Error>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut hooks = PgHookRegistry::new();
    for table in [
        "Incident",
        "IncidentStateTimeline",
        "IncidentInternalNote",
        "IncidentPublicNote",
        "Alert",
        "AlertStateTimeline",
        "AlertInternalNote",
        "OnCallDutyPolicyExecutionLog",
        "SecurityCaseNote",
        "AIRun",
    ] {
        hooks.register(
            table,
            Arc::new(RecordingHook {
                table,
                events: Arc::clone(&events),
            }),
        )?;
    }
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    Ok((service, events))
}

#[tokio::test]
async fn unwired_writer_refuses_all_write_tools_and_writes_zero_rows() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let a = seed_tenant(&pool, "unwired").await?;
    let exec =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx(a.project_id, a.user_id));
    let pid = a.project_id.to_string();

    let calls: Vec<(&str, Value)> = vec![
        ("create_incident", json!({ "title": "Should fail" })),
        (
            "acknowledge_incident",
            json!({ "incidentId": a.incident_id }),
        ),
        ("resolve_incident", json!({ "incidentId": a.incident_id })),
        ("create_alert", json!({ "title": "Should fail" })),
        ("acknowledge_alert", json!({ "alertId": a.alert_id })),
        ("resolve_alert", json!({ "alertId": a.alert_id })),
        (
            "create_incident_note",
            json!({ "incidentId": a.incident_id, "note": "n" }),
        ),
        (
            "post_incident_status_update",
            json!({ "incidentId": a.incident_id, "note": "n" }),
        ),
        (
            "create_alert_note",
            json!({ "alertId": a.alert_id, "note": "n" }),
        ),
        (
            "change_incident_severity",
            json!({ "incidentId": a.incident_id, "severityName": "SEV1" }),
        ),
        (
            "start_investigation",
            json!({ "incidentId": a.incident_id }),
        ),
        (
            "run_runbook",
            json!({ "runbookId": a.runbook_id, "incidentId": a.incident_id }),
        ),
        (
            "page_on_call_policy",
            json!({ "onCallDutyPolicyId": a.policy_id, "incidentId": a.incident_id }),
        ),
        (
            "add_security_case_note",
            json!({ "securityCaseId": a.security_case_id, "note": "n" }),
        ),
    ];

    for (tool, args) in calls {
        let err = exec
            .execute_observability_tool(&pid, tool, &args_map(args))
            .await
            .err()
            .ok_or_else(|| format!("expected {tool} to fail without writer"))?;
        assert!(
            err.contains(TOOL_CREATES_NOT_WIRED_MESSAGE),
            "{tool} returned unexpected error: {err}"
        );
    }

    let inc_notes: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentInternalNote""#)
        .fetch_one(&pool)
        .await?;
    let ai_runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(inc_notes, 0);
    assert_eq!(ai_runs, 0);
    Ok(())
}

#[tokio::test]
async fn cross_tenant_idor_and_viewer_rbac_refused_with_zero_rows_written() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let a = seed_tenant(&pool, "a").await?;
    let b = seed_tenant(&pool, "b").await?;
    let (service, _events) = build_hooked_service(&pool)?;

    // Caller in Project A has full ProjectOwner permissions in Project A, attempting to target Project B records.
    let owner_a =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx(a.project_id, a.user_id))
            .with_record_writer(
                Arc::clone(&service),
                props_with_permissions(a.project_id, a.user_id, &["ProjectOwner"]),
            );
    let pid_a = a.project_id.to_string();

    let idor_calls: Vec<(&str, Value)> = vec![
        (
            "acknowledge_incident",
            json!({ "incidentId": b.incident_id }),
        ),
        ("resolve_incident", json!({ "incidentId": b.incident_id })),
        (
            "create_incident_note",
            json!({ "incidentId": b.incident_id, "note": "idor" }),
        ),
        (
            "post_incident_status_update",
            json!({ "incidentId": b.incident_id, "note": "idor" }),
        ),
        (
            "change_incident_severity",
            json!({ "incidentId": b.incident_id, "severityName": "SEV1" }),
        ),
        ("acknowledge_alert", json!({ "alertId": b.alert_id })),
        ("resolve_alert", json!({ "alertId": b.alert_id })),
        (
            "create_alert_note",
            json!({ "alertId": b.alert_id, "note": "idor" }),
        ),
        (
            "start_investigation",
            json!({ "incidentId": b.incident_id }),
        ),
        ("start_investigation", json!({ "alertId": b.alert_id })),
        ("run_runbook", json!({ "runbookId": b.runbook_id })),
        (
            "run_runbook",
            json!({ "runbookId": a.runbook_id, "incidentId": b.incident_id }),
        ),
        (
            "page_on_call_policy",
            json!({ "onCallDutyPolicyId": b.policy_id, "incidentId": a.incident_id }),
        ),
        (
            "page_on_call_policy",
            json!({ "onCallDutyPolicyId": a.policy_id, "incidentId": b.incident_id }),
        ),
        (
            "add_security_case_note",
            json!({ "securityCaseId": b.security_case_id, "note": "idor" }),
        ),
    ];

    for (tool, args) in idor_calls {
        let res = owner_a
            .execute_observability_tool(&pid_a, tool, &args_map(args))
            .await;
        assert!(
            res.is_err(),
            "cross-tenant IDOR must fail for {tool}, got: {res:?}"
        );
    }

    // Viewer in Project A attempting write operations on Project A's own records must be refused by PgService RBAC.
    let viewer_a =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx(a.project_id, a.user_id))
            .with_record_writer(
                Arc::clone(&service),
                props_with_permissions(a.project_id, a.user_id, &["Viewer"]),
            );
    let viewer_calls: Vec<(&str, Value)> = vec![
        ("create_incident", json!({ "title": "Viewer incident" })),
        (
            "acknowledge_incident",
            json!({ "incidentId": a.incident_id }),
        ),
        ("resolve_incident", json!({ "incidentId": a.incident_id })),
        ("create_alert", json!({ "title": "Viewer alert" })),
        ("acknowledge_alert", json!({ "alertId": a.alert_id })),
        (
            "create_incident_note",
            json!({ "incidentId": a.incident_id, "note": "viewer" }),
        ),
        (
            "post_incident_status_update",
            json!({ "incidentId": a.incident_id, "note": "viewer" }),
        ),
        (
            "create_alert_note",
            json!({ "alertId": a.alert_id, "note": "viewer" }),
        ),
        (
            "change_incident_severity",
            json!({ "incidentId": a.incident_id, "severityName": "SEV1" }),
        ),
        (
            "start_investigation",
            json!({ "incidentId": a.incident_id }),
        ),
        (
            "run_runbook",
            json!({ "runbookId": a.runbook_id, "incidentId": a.incident_id }),
        ),
        (
            "page_on_call_policy",
            json!({ "onCallDutyPolicyId": a.policy_id, "incidentId": a.incident_id }),
        ),
        (
            "add_security_case_note",
            json!({ "securityCaseId": a.security_case_id, "note": "viewer" }),
        ),
    ];

    for (tool, args) in viewer_calls {
        let res = viewer_a
            .execute_observability_tool(&pid_a, tool, &args_map(args))
            .await;
        assert!(
            res.is_err(),
            "Viewer must be refused on {tool}, got: {res:?}"
        );
    }

    // Verify 0 side-effect rows were written across every table.
    for table in [
        "IncidentStateTimeline",
        "IncidentInternalNote",
        "IncidentPublicNote",
        "AlertStateTimeline",
        "AlertInternalNote",
        "AIRun",
        "RunbookExecution",
        "OnCallDutyPolicyExecutionLog",
        "SecurityCaseNote",
    ] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}""#
        )))
        .fetch_one(&pool)
        .await?;
        assert_eq!(count, 0, "expected 0 rows in {table} after refused calls");
    }
    Ok(())
}

#[tokio::test]
async fn authorized_writes_run_through_pg_service_fire_hooks_and_enforce_invariants() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let a = seed_tenant(&pool, "ok").await?;
    let (service, events) = build_hooked_service(&pool)?;
    let exec =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx(a.project_id, a.user_id))
            .with_record_writer(
                Arc::clone(&service),
                props_with_permissions(a.project_id, a.user_id, &["ProjectOwner"]),
            );
    let pid = a.project_id.to_string();

    // 1. create_incident respects severityName & initialState and fires Incident hook.
    let created_inc = exec
        .execute_observability_tool(
            &pid,
            "create_incident",
            &args_map(json!({
                "title": "API Latency Spike",
                "description": "p99 > 2s",
                "severityName": "sev1",
                "initialState": "acknowledged"
            })),
        )
        .await?;
    let inc_val: Value = serde_json::from_str(&created_inc.text)?;
    let new_inc_id = Uuid::parse_str(inc_val["incidentId"].as_str().unwrap_or_default())?;
    let (stored_state, stored_sev): (Uuid, Uuid) = sqlx::query_as(
        r#"SELECT "currentIncidentStateId", "incidentSeverityId" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(new_inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_state, a.inc_state_ack);
    assert_eq!(stored_sev, a.inc_sev_high);

    // 2. acknowledge_incident & resolve_incident create IncidentStateTimeline rows through PgService.
    exec.execute_observability_tool(
        &pid,
        "acknowledge_incident",
        &args_map(json!({ "incidentId": a.incident_id })),
    )
    .await?;
    exec.execute_observability_tool(
        &pid,
        "resolve_incident",
        &args_map(json!({ "incidentId": a.incident_id })),
    )
    .await?;
    let inc_timelines: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
    )
    .bind(a.incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(inc_timelines, 2);

    // 3. create_incident_note & post_incident_status_update (private incident refused!).
    exec.execute_observability_tool(
        &pid,
        "create_incident_note",
        &args_map(json!({ "incidentId": a.incident_id, "note": "Internal findings" })),
    )
    .await?;
    exec.execute_observability_tool(
        &pid,
        "post_incident_status_update",
        &args_map(json!({ "incidentId": a.incident_id, "note": "Investigating now", "notifySubscribers": false })),
    )
    .await?;
    let priv_err = exec
        .execute_observability_tool(
            &pid,
            "post_incident_status_update",
            &args_map(json!({ "incidentId": a.private_incident_id, "note": "Should not leak" })),
        )
        .await
        .err()
        .ok_or("expected private incident public note to fail")?;
    assert!(
        priv_err.contains("Private incidents cannot have public notes"),
        "{priv_err}"
    );

    // 4. change_incident_severity updates through PgService and fires update hook.
    exec.execute_observability_tool(
        &pid,
        "change_incident_severity",
        &args_map(json!({ "incidentId": a.incident_id, "severityName": "SEV1" })),
    )
    .await?;
    let updated_sev: Uuid =
        sqlx::query_scalar(r#"SELECT "incidentSeverityId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(a.incident_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(updated_sev, a.inc_sev_high);

    // 5. Alert lifecycle + alert note.
    let created_alert = exec
        .execute_observability_tool(
            &pid,
            "create_alert",
            &args_map(json!({ "title": "Disk 95%", "severityName": "Critical" })),
        )
        .await?;
    assert!(created_alert.text.contains("alertId"));
    exec.execute_observability_tool(
        &pid,
        "acknowledge_alert",
        &args_map(json!({ "alertId": a.alert_id })),
    )
    .await?;
    exec.execute_observability_tool(
        &pid,
        "resolve_alert",
        &args_map(json!({ "alertId": a.alert_id })),
    )
    .await?;
    exec.execute_observability_tool(
        &pid,
        "create_alert_note",
        &args_map(json!({ "alertId": a.alert_id, "note": "Checked volume" })),
    )
    .await?;
    let alert_timelines: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AlertStateTimeline" WHERE "alertId" = $1"#)
            .bind(a.alert_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(alert_timelines, 2);

    // 6. start_investigation creates AIRun, enqueues AIInvestigation job, and dedupes second call.
    let inv1 = exec
        .execute_observability_tool(
            &pid,
            "start_investigation",
            &args_map(json!({ "incidentId": a.incident_id })),
        )
        .await?;
    assert!(inv1.text.contains("\"status\":\"Queued\""), "{}", inv1.text);
    let inv2 = exec
        .execute_observability_tool(
            &pid,
            "start_investigation",
            &args_map(json!({ "incidentId": a.incident_id })),
        )
        .await?;
    assert!(inv2.text.contains("AlreadyRunning"), "{}", inv2.text);
    let ai_run_count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(ai_run_count, 1);

    // 7. run_runbook, page_on_call_policy (refusing archived policy), and add_security_case_note.
    let rb = exec
        .execute_observability_tool(
            &pid,
            "run_runbook",
            &args_map(json!({ "runbookId": a.runbook_id, "incidentId": a.incident_id })),
        )
        .await?;
    assert!(rb.text.contains("runbookExecutionId"), "{}", rb.text);

    let arch_err = exec
        .execute_observability_tool(
            &pid,
            "page_on_call_policy",
            &args_map(
                json!({ "onCallDutyPolicyId": a.archived_policy_id, "incidentId": a.incident_id }),
            ),
        )
        .await
        .err()
        .ok_or("expected archived policy to fail")?;
    assert!(arch_err.contains("archived"), "{arch_err}");

    let paged = exec
        .execute_observability_tool(
            &pid,
            "page_on_call_policy",
            &args_map(json!({ "onCallDutyPolicyId": a.policy_id, "incidentId": a.incident_id })),
        )
        .await?;
    assert!(paged.text.contains("executionLogId"), "{}", paged.text);

    let sec_note = exec
        .execute_observability_tool(
            &pid,
            "add_security_case_note",
            &args_map(
                json!({ "securityCaseId": a.security_case_id, "note": "Containment checked" }),
            ),
        )
        .await?;
    assert!(sec_note.text.contains("noteId"), "{}", sec_note.text);

    // Confirm PgService hooks fired for every mutated model.
    let recorded = events.lock().clone();
    for expected in [
        "create:Incident",
        "create:IncidentStateTimeline",
        "create:IncidentInternalNote",
        "create:IncidentPublicNote",
        "update:Incident",
        "create:Alert",
        "create:AlertStateTimeline",
        "create:AlertInternalNote",
        "create:AIRun",
        "create:OnCallDutyPolicyExecutionLog",
        "create:SecurityCaseNote",
    ] {
        assert!(
            recorded.iter().any(|e| e == expected),
            "expected PgService hook '{expected}' to fire; got: {recorded:?}"
        );
    }

    // Also keep unused field warnings zero by checking seeded IDs remain consistent.
    assert_ne!(a.inc_state_created, a.inc_state_resolved);
    assert_ne!(a.inc_sev_low, a.inc_sev_high);
    assert_ne!(a.alert_state_created, a.alert_state_ack);
    assert_ne!(a.alert_state_resolved, a.alert_sev);
    Ok(())
}

/// OneUptime AI wrote it from what it read, telemetry included: it keeps its formatting, and
/// mentions nobody and loads no picture where it is shown (`FeedMarkdown.aiWritten`).
#[tokio::test]
async fn what_the_ai_writes_acts_on_nothing_by_itself() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let a = seed_tenant(&pool, "written").await?;
    let (service, _events) = build_hooked_service(&pool)?;
    let exec =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx(a.project_id, a.user_id))
            .with_record_writer(
                service,
                props_with_permissions(a.project_id, a.user_id, &["ProjectOwner"]),
            );
    let written = "<!channel> **Disk full** ![graph](https://example.com/graph.png)";
    let calls = [
        (
            "create_incident",
            json!({ "title": "Disk", "description": written, "severityName": "SEV1" }),
            r#"SELECT "description" FROM "Incident" WHERE "title" = 'Disk'"#,
        ),
        (
            "create_alert",
            json!({ "title": "Disk", "description": written, "severityName": "Critical" }),
            r#"SELECT "description" FROM "Alert" WHERE "title" = 'Disk'"#,
        ),
        (
            "create_incident_note",
            json!({ "incidentId": a.incident_id, "note": written }),
            r#"SELECT "note" FROM "IncidentInternalNote""#,
        ),
        (
            "post_incident_status_update",
            json!({ "incidentId": a.incident_id, "note": written, "notifySubscribers": false }),
            r#"SELECT "note" FROM "IncidentPublicNote""#,
        ),
        (
            "create_alert_note",
            json!({ "alertId": a.alert_id, "note": written }),
            r#"SELECT "note" FROM "AlertInternalNote""#,
        ),
        (
            "add_security_case_note",
            json!({ "securityCaseId": a.security_case_id, "note": written }),
            r#"SELECT "note" FROM "SecurityCaseNote""#,
        ),
    ];
    for (tool, arguments, stored) in calls {
        exec.execute_observability_tool(&a.project_id.to_string(), tool, &args_map(arguments))
            .await?;
        let stored: String = sqlx::query_scalar(stored).fetch_one(&pool).await?;
        assert!(stored.contains("**Disk full**"), "{tool}: {stored}");
        assert!(!stored.contains("<!channel>"), "{tool}: {stored}");
        assert!(!stored.contains("!["), "{tool}: {stored}");
    }
    Ok(())
}

/// A label of the project.
async fn label(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(
        r##"INSERT INTO "Label" (version, "projectId", name, slug, color)
            VALUES (1, $1, $2, $3, '#000000') RETURNING "_id""##,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?)
}

/// `record` of `table` ("Runbook", "OnCallDutyPolicy") carries `label`.
async fn put_label(
    pool: &PgPool,
    table: &str,
    column: &str,
    record: Uuid,
    label: Uuid,
) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}Label" ("{column}", "labelId") VALUES ($1, $2)"#
    )))
    .bind(record)
    .bind(label)
    .execute(pool)
    .await?;
    Ok(())
}

/// `permission`, limited to the records that carry `label`.
fn limited_to(label: Uuid, row: UserPermission) -> UserPermission {
    UserPermission {
        label_ids: vec![label.to_string()],
        ..row
    }
}

const RUN_REFUSED: &str = "You do not have permission to start runbook executions in this project.";

/// Ask AI starts a runbook for whom the dashboard's Run Runbook starts it: somebody whose grant
/// to run runbooks reaches that one (`RunbookRunAccess`). A grant that only shows them the
/// runbook starts nothing.
#[tokio::test]
async fn a_runbook_is_started_only_for_who_may_run_that_runbook() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let a = seed_tenant(&pool, "a").await?;
    let b = seed_tenant(&pool, "b").await?;
    let (service, _) = build_hooked_service(&pool)?;
    let payments = label(&pool, a.project_id, "payments").await?;
    let search = label(&pool, a.project_id, "search").await?;
    let refund = a.runbook_id;
    put_label(&pool, "Runbook", "runbookId", refund, payments).await?;
    let reindex: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
           VALUES (1, $1, 'Rebuild the index', 'rebuild-the-index', TRUE,
                   '[{"order":1,"title":"Step 1"}]'::jsonb)
           RETURNING "_id""#,
    )
    .bind(a.project_id)
    .fetch_one(&pool)
    .await?;
    put_label(&pool, "Runbook", "runbookId", reindex, search).await?;

    // Everybody but the last sees both runbooks.
    let allow = |permission: &str| UserPermission::allow(permission);
    let runs_payments = vec![
        limited_to(payments, allow("RunbookMember")),
        allow("Viewer"),
    ];
    let runs_all_but_search = vec![
        allow("RunbookMember"),
        limited_to(search, UserPermission::block("RunbookMember")),
        allow("Viewer"),
    ];
    let moves_runs_along = vec![allow("EditRunbookExecution"), allow("Viewer")];
    let starts_every_run = vec![allow("CreateRunbookExecution")];
    let calls = [
        (&runs_payments, refund, Ok("Scheduled")),
        (&runs_payments, reindex, Err(RUN_REFUSED)),
        (&runs_all_but_search, refund, Ok("Scheduled")),
        (&runs_all_but_search, reindex, Err(RUN_REFUSED)),
        (&moves_runs_along, refund, Err(RUN_REFUSED)),
        (&starts_every_run, reindex, Ok("Scheduled")),
        (&starts_every_run, b.runbook_id, Err("Runbook not found.")),
        (&starts_every_run, Uuid::new_v4(), Err("Runbook not found.")),
    ];
    for (case, (who, runbook, expected)) in calls.into_iter().enumerate() {
        let answer =
            PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx(a.project_id, a.user_id))
                .with_record_writer(
                    Arc::clone(&service),
                    props_with_rows(a.project_id, a.user_id, who.clone()),
                )
                .execute_observability_tool(
                    &a.project_id.to_string(),
                    "run_runbook",
                    &args_map(json!({ "runbookId": runbook })),
                )
                .await;
        match (answer, expected) {
            (Ok(started), Ok(says)) => assert!(started.text.contains(says), "{case}: {started:?}"),
            (Err(refusal), Err(says)) => assert_eq!(refusal, says, "{case}"),
            (answer, _) => return Err(format!("{case}: {answer:?}").into()),
        }
    }
    let started: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "runbookId" FROM "RunbookExecution" ORDER BY "createdAt", "_id""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(started, [refund, refund, reindex]);
    Ok(())
}

/// A run for a private incident is started only with the permissions of the teams that own it,
/// as the dashboard's Run Runbook asks (`RunbookPrivateRecordAccess.assertMayStartFor`).
#[tokio::test]
async fn a_runbook_runs_for_a_private_incident_only_where_its_owners_may_run_runbooks() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let a = seed_tenant(&pool, "private").await?;
    let (service, _) = build_hooked_service(&pool)?;
    let mut teams = Vec::new();
    for name in ["Runs runbooks", "Watches"] {
        let team: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Team" (version, "projectId", name, slug) VALUES (1, $1, $2, $3)
               RETURNING "_id""#,
        )
        .bind(a.project_id)
        .bind(name)
        .bind(format!("team-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES (1, $1, $2, $3, TRUE)"#,
        )
        .bind(a.project_id)
        .bind(team)
        .bind(a.user_id)
        .execute(&pool)
        .await?;
        teams.push(team);
    }
    let of_team = |team: Uuid, permission: &str| UserPermission {
        team_id: Some(team.to_string()),
        ..UserPermission::allow(permission)
    };
    let [runs_runbooks, watches] = teams[..] else {
        return Err("two teams".into());
    };
    let person = props_with_rows(
        a.project_id,
        a.user_id,
        vec![
            of_team(runs_runbooks, "RunbookMember"),
            of_team(watches, "Viewer"),
        ],
    );
    let exec =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx(a.project_id, a.user_id))
            .with_record_writer(Arc::clone(&service), person);
    let pid = a.project_id.to_string();
    let run_for =
        |incident: Uuid| args_map(json!({ "runbookId": a.runbook_id, "incidentId": incident }));
    let own = |team: Uuid| {
        sqlx::query(
            r#"INSERT INTO "IncidentOwnerTeam" (version, "projectId", "incidentId", "teamId")
               VALUES (1, $1, $2, $3)"#,
        )
        .bind(a.project_id)
        .bind(a.private_incident_id)
        .bind(team)
        .execute(&pool)
    };

    // The team that lets them see it runs no runbooks.
    own(watches).await?;
    let refused = exec
        .execute_observability_tool(&pid, "run_runbook", &run_for(a.private_incident_id))
        .await;
    assert_eq!(
        refused.err().as_deref(),
        Some("You do not have permission to run a runbook for this incident. This incident is private, so it is changed only with the permissions of the teams that own it and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner.")
    );
    // Nothing more is asked of an incident that is not private.
    exec.execute_observability_tool(&pid, "run_runbook", &run_for(a.incident_id))
        .await?;
    own(runs_runbooks).await?;
    exec.execute_observability_tool(&pid, "run_runbook", &run_for(a.private_incident_id))
        .await?;
    let runs_for: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "incidentId" FROM "RunbookExecution" ORDER BY "createdAt", "_id""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(runs_for, [a.incident_id, a.private_incident_id]);
    Ok(())
}

/// Paging is a row the person makes themselves, so a policy their grant to page does not reach
/// pages nobody, however widely another grant shows it.
#[tokio::test]
async fn a_policy_is_paged_only_by_who_may_page_that_policy() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let a = seed_tenant(&pool, "paging").await?;
    let (service, _) = build_hooked_service(&pool)?;
    let payments = label(&pool, a.project_id, "payments").await?;
    let search = label(&pool, a.project_id, "search").await?;
    put_label(
        &pool,
        "OnCallDutyPolicy",
        "onCallDutyPolicyId",
        a.policy_id,
        payments,
    )
    .await?;
    let pages = |label: Uuid| {
        PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx(a.project_id, a.user_id))
            .with_record_writer(
                Arc::clone(&service),
                props_with_rows(
                    a.project_id,
                    a.user_id,
                    vec![
                        limited_to(label, UserPermission::allow("OnCallMember")),
                        UserPermission::allow("Viewer"),
                    ],
                ),
            )
    };
    let pid = a.project_id.to_string();
    let page = args_map(json!({ "onCallDutyPolicyId": a.policy_id, "incidentId": a.incident_id }));
    let refused = pages(search)
        .execute_observability_tool(&pid, "page_on_call_policy", &page)
        .await;
    assert!(refused.is_err(), "{refused:?}");
    pages(payments)
        .execute_observability_tool(&pid, "page_on_call_policy", &page)
        .await?;
    let paged: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(paged, 1);
    Ok(())
}
