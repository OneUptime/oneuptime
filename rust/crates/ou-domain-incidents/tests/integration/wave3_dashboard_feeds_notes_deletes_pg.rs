//! Comprehensive live PostgreSQL regression tests for Epic #14394 Wave 3 Worker 3G:
//! - `#14421` Finding 2: `POST /incident/active/get-list` & `/incident/active/count` parity
//! - `#14421` Finding 3: Activity feeds across all 6 feed tables + `ou_jobs` follow-up enqueues
//!   + `StateTimelineEngine` wiring `create_state_change_feed_items`
//! - `#14421` Finding 4: `PublicNoteHooks` approval gating on all 3 public note tables
//! - `#14421` Finding 5: Postmortem hooks (`IncidentPostmortemVersion`, `IncidentPostmortemComment`,
//!   `IncidentPostmortemActionItem`)
//! - `#14421` Finding 6: Defaulting `postedAt` on all 5 internal note tables
//! - `#14406` Finding 1: Delete hooks on all 5 state timeline tables, `Incident`, `Alert`,
//!   `ScheduledMaintenance`, `OnCallDutyPolicy` (archive + delete guard & run cancellation),
//!   `execute_pending_runs` stopping runs whose policy was deleted, `OnCallDutyPolicySchedule`,
//!   and `PublicNoteApprovalStep`

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::escalation::{
    EscalationEngine, OnCallDutyPolicyStatus, StartExecutionRequest, TriggeredRecordKind,
    ON_CALL_PAGE_SENT_STATUS_MESSAGE,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, ATTACHMENTS_OF_PUBLISHED_NOTE_MESSAGE,
    LAST_ACTIVE_ON_CALL_POLICY_MESSAGE, LAST_APPROVAL_STEP_WHILE_ON_MESSAGE,
    PRIVATE_EPISODE_PUBLIC_NOTE_MESSAGE, PRIVATE_INCIDENT_PUBLIC_NOTE_MESSAGE,
};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::execute_pending::{
    execute_pending_runs, ExecutePendingDeps, POLICY_DELETED_STOPPED_MESSAGE,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, IncidentsStore, OnCallStore,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, StateTimelineRecordKind, SystemClock,
    UndeliveredNotificationDispatcher,
};
use ou_domain_incidents::state_timeline::{
    only_state_delete_message, StateTimelineEngine, StateTransitionRequest,
    StateTransitionSideEffects,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::ServerEmailEnvironmentReading;
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_wire::HEADER_MULTI_TENANT;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The stack these tests run on: a server worker's (tokio's default, 2 MiB). Their creates run
/// hooks that create more inside them, and every such create's futures must fit the stack a
/// worker has, or a server would overflow it where these tests do (#15108). In an unoptimized
/// build the deepest of them needed under 1.5 MiB on 2026-12-19.
const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `test` to its end on a runtime of its own, on a thread of [`DEEP_HOOKS_STACK_BYTES`].
fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: std::future::Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?
        .join();
    joined.map_err(|_| "the test's thread panicked")?
}

#[test]
fn incident_severity_updates_snapshot_only_actual_changes_even_with_other_fields() -> TestResult {
    on_a_deep_stack(|| async {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        ensure_ou_jobs_table(&pool).await?;
        let (project_id, user, _) = seed_project_and_users(&pool).await?;
        let states = seed_states(&pool, project_id).await?;
        let minor = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived") VALUES ($1, 1, $2, 'Minor', 'minor', '#ff0000', 2, false)"#)
        .bind(minor).bind(project_id).execute(&pool).await?;
        let service = build_service(
            &pool,
            &IncidentsHookDeps::default().with_postgres(pool.clone()),
        )?;
        let props = owner_props(user, project_id);
        let initial_policy = Uuid::new_v4();
        let escalated_policy = Uuid::new_v4();
        for (severity, policy) in [(minor, initial_policy), (states.inc_sev, escalated_policy)] {
            let rule = Uuid::new_v4();
            sqlx::query(r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $3)"#)
            .bind(policy).bind(project_id).bind(policy.to_string()).execute(&pool).await?;
            sqlx::query(r#"INSERT INTO "IncidentOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "pageAs") VALUES ($1, 1, $2, 'Severity rule', true, 'Right Away', 'Responders')"#)
            .bind(rule).bind(project_id).execute(&pool).await?;
            sqlx::query(r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId") VALUES ($1, $2)"#)
            .bind(rule).bind(policy).execute(&pool).await?;
            sqlx::query(r#"INSERT INTO "IncidentOnCallRuleIncidentSeverity" ("incidentOnCallRuleId", "incidentSeverityId") VALUES ($1, $2)"#)
            .bind(rule).bind(severity).execute(&pool).await?;
        }
        let created = service
        .create_with(
            table("Incident")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id, "title": "Slow service", "incidentSeverityId": minor,
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
        let incident = created["_id"].as_str().ok_or("incident id")?;
        let initially_scheduled: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "onCallDutyPolicyId" FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1::uuid"#)
        .bind(incident).fetch_all(&pool).await?;
        assert_eq!(initially_scheduled, vec![initial_policy]);
        for severity in [
            minor.to_string(),
            states.inc_sev.to_string(),
            states.inc_sev.to_string().to_uppercase(),
            states.inc_sev.to_string(),
        ] {
            service.update_one_by(table("Incident")?, obj(json!({"_id": incident, "projectId": project_id})), row(json!({
            "incidentSeverityId": severity, "title": "Service affected", "rootCause": "Private diagnosis",
        })), &props).await?;
        }
        let changes: Vec<(Option<String>, String)> = sqlx::query_as(r#"SELECT "incidentSeverityChangedFromName", "incidentSeverityChangedToName" FROM "IncidentFeed" WHERE "incidentId" = $1::uuid AND "incidentSeverityChangedToName" IS NOT NULL"#)
        .bind(incident).fetch_all(&pool).await?;
        assert_eq!(changes, vec![(Some("Minor".into()), "Critical".into())]);
        let mut scheduled: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "onCallDutyPolicyId" FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1::uuid"#)
        .bind(incident).fetch_all(&pool).await?;
        scheduled.sort();
        let mut expected = vec![initial_policy, escalated_policy];
        expected.sort();
        assert_eq!(scheduled, expected);
        Ok(())
    })
}

fn table(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("missing table {name}").into())
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn build_service(pool: &PgPool, deps: &IncidentsHookDeps) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let base_deps = ModelHookDeps::default().with_postgres(pool.clone());
    register_base_model_hooks(&mut hooks, &base_deps)?;
    register_model_hooks(&mut hooks, deps)?;
    ou_domain_core::monitor_status_hooks::register_monitor_status_hooks(
        &mut hooks,
        Arc::new(LocalCacheBackend::new(1_000)),
        ou_model_hooks::DashboardUrl::new(false, "localhost"),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

async fn ensure_ou_jobs_table(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
               "id" BIGSERIAL PRIMARY KEY NOT NULL,
               "queue" VARCHAR(100) NOT NULL,
               "payload" JSONB NOT NULL,
               "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
               "priority" INT4 NOT NULL DEFAULT 0,
               "attempts" INT4 NOT NULL DEFAULT 0,
               "max_attempts" INT4 NOT NULL DEFAULT 5,
               "idempotency_key" VARCHAR(200) NULL,
               "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "locked_by" VARCHAR(128) NULL,
               "lease_expires_at" TIMESTAMPTZ NULL,
               "last_error" TEXT NULL,
               "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
           )"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_project_and_users(pool: &PgPool) -> TestResult<(Uuid, Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("p-{}", project_id.simple()))
    .execute(pool)
    .await?;
    for (uid, email, name) in [
        (user_a, "alice@acme.test", "Alice"),
        (user_b, "bob@acme.test", "Bob"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("u-{}", uid.simple()))
        .execute(pool)
        .await?;
    }
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Engineering', $3, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("t-{}", team_id.simple()))
    .execute(pool)
    .await?;
    for uid in [user_a, user_b] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" (
                   "_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }
    Ok((project_id, user_a, user_b))
}

fn owner_props(user_id: Uuid, project_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn member_props(user_id: Uuid, project_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

struct SeededStates {
    inc_created: Uuid,
    inc_ack: Uuid,
    inc_resolved: Uuid,
    inc_sev: Uuid,
    _alert_created: Uuid,
    alert_ack: Uuid,
    _alert_resolved: Uuid,
    alert_sev: Uuid,
    maint_scheduled: Uuid,
    maint_ongoing: Uuid,
    _maint_ended: Uuid,
    mon_op: Uuid,
    mon_offline: Uuid,
}

async fn seed_states(pool: &PgPool, project_id: Uuid) -> TestResult<SeededStates> {
    let inc_created = Uuid::new_v4();
    let inc_ack = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    for (id, name, order, is_c, is_a, is_r) in [
        (inc_created, "Created", 1, true, false, false),
        (inc_ack, "Acknowledged", 2, false, true, false),
        (inc_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, $7, $8, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", id.simple()))
        .bind(order)
        .bind(is_c)
        .bind(is_a)
        .bind(is_r)
        .execute(pool)
        .await?;
    }
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1, NOW(), NOW())"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("isev-{}", inc_sev.simple()))
    .execute(pool)
    .await?;

    let alert_created = Uuid::new_v4();
    let alert_ack = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    for (id, name, order, is_c, is_a, is_r) in [
        (alert_created, "Triggered", 1, true, false, false),
        (alert_ack, "Acknowledged", 2, false, true, false),
        (alert_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" (
                   "_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, '#f59e0b', $4, $5, $6, $7, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order)
        .bind(is_c)
        .bind(is_a)
        .bind(is_r)
        .execute(pool)
        .await?;
    }
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'High', $3, '#f97316', 1, NOW(), NOW())"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{}", alert_sev.simple()))
    .execute(pool)
    .await?;

    let maint_scheduled = Uuid::new_v4();
    let maint_ongoing = Uuid::new_v4();
    let maint_ended = Uuid::new_v4();
    for (id, name, order, is_s, is_o, is_e) in [
        (maint_scheduled, "Scheduled", 1, true, false, false),
        (maint_ongoing, "Ongoing", 2, false, true, false),
        (maint_ended, "Ended", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "isScheduledState", "isOngoingState", "isEndedState",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, '#3b82f6', $5, $6, $7, $8, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("sms-{}", id.simple()))
        .bind(order)
        .bind(is_s)
        .bind(is_o)
        .bind(is_e)
        .execute(pool)
        .await?;
    }

    let mon_op = Uuid::new_v4();
    let mon_offline = Uuid::new_v4();
    for (id, name, prio, is_op) in [
        (mon_op, "Operational", 1, true),
        (mon_offline, "Offline", 2, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (
                   "_id", "version", "projectId", "name", "slug", "color", "priority",
                   "isOperationalState", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, '#22c55e', $5, $6, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("ms-{}", id.simple()))
        .bind(prio)
        .bind(is_op)
        .execute(pool)
        .await?;
    }

    Ok(SeededStates {
        inc_created,
        inc_ack,
        inc_resolved,
        inc_sev,
        _alert_created: alert_created,
        alert_ack,
        _alert_resolved: alert_resolved,
        alert_sev,
        maint_scheduled,
        maint_ongoing,
        _maint_ended: maint_ended,
        mon_op,
        mon_offline,
    })
}

async fn send_router_json(
    router: &axum::Router,
    uri: &str,
    headers: &[(&str, &str)],
    payload: &Value,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json");
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(Body::from(serde_json::to_vec(payload)?))?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, json))
}

#[tokio::test]
async fn active_incidents_list_and_count_live_pg_parity() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (proj_a, user_a, _) = seed_project_and_users(&pool).await?;
    let states_a = seed_states(&pool, proj_a).await?;

    let proj_b = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Beta', $2, NOW(), NOW())"#,
    )
    .bind(proj_b)
    .bind(format!("p-{}", proj_b.simple()))
    .execute(&pool)
    .await?;
    let states_b = seed_states(&pool, proj_b).await?;

    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Primary API', $3, 'API', $4, NOW(), NOW())"#,
    )
    .bind(mon_id)
    .bind(proj_a)
    .bind(format!("mon-{}", mon_id.simple()))
    .bind(states_a.mon_offline)
    .execute(&pool)
    .await?;

    let inc_unack = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_done = Uuid::new_v4();
    let inc_b = Uuid::new_v4();
    for (id, pid, sid, sev, title, num) in [
        (
            inc_unack,
            proj_a,
            states_a.inc_created,
            states_a.inc_sev,
            "Unacked Outage",
            10,
        ),
        (
            inc_acked,
            proj_a,
            states_a.inc_ack,
            states_a.inc_sev,
            "Acked Outage",
            20,
        ),
        (
            inc_done,
            proj_a,
            states_a.inc_resolved,
            states_a.inc_sev,
            "Resolved Outage",
            30,
        ),
        (
            inc_b,
            proj_b,
            states_b.inc_created,
            states_b.inc_sev,
            "Beta Hidden Outage",
            1,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId",
                   "incidentNumber", "incidentNumberWithPrefix",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(pid)
        .bind(title)
        .bind(format!("inc-{}", id.simple()))
        .bind(sid)
        .bind(sev)
        .bind(num)
        .bind(format!("INC-{num}"))
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_unack)
        .bind(mon_id)
        .execute(&pool)
        .await?;

    let resolver = Arc::new(InMemoryAuthResolver::default());
    resolver.add_project(ProjectAuthState {
        project_id: proj_a.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        user_a.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![proj_a.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        user_a.to_string(),
        proj_a.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_a.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let auth_header = format!("Bearer {token}");

    let pg_incidents: Arc<dyn IncidentsStore> = Arc::new(PgIncidentsStore::new(pool.clone()));
    let pg_oncall: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None));
    let state = IncidentsDomainState::new(
        resolver,
        pg_incidents,
        pg_oncall,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        "test-secret",
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    );
    let router = build_router(state);
    let headers = [
        ("authorization", auth_header.as_str()),
        (HEADER_MULTI_TENANT, "true"),
    ];

    // 1. Active list with relations + sort ASC -> 2 incidents in proj_a, excludes resolved & proj_b.
    let (status, body) = send_router_json(
        &router,
        "/incident/active/get-list",
        &headers,
        &json!({
            "select": {
                "_id": true,
                "title": true,
                "incidentNumber": true,
                "incidentNumberWithPrefix": true,
                "project": { "_id": true, "name": true },
                "currentIncidentState": { "_id": true, "name": true, "isCreatedState": true },
                "incidentSeverity": { "_id": true, "name": true },
                "monitors": { "_id": true, "name": true }
            },
            "sort": { "incidentNumber": "ASC" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["count"], 2);
    let rows = body["data"].as_array().ok_or("expected data array")?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["_id"], inc_unack.to_string());
    assert_eq!(rows[0]["project"]["name"], "Acme");
    assert_eq!(rows[0]["currentIncidentState"]["name"], "Created");
    assert_eq!(rows[0]["incidentSeverity"]["name"], "Critical");
    assert_eq!(rows[0]["monitors"][0]["name"], "Primary API");
    assert_eq!(rows[1]["_id"], inc_acked.to_string());

    // 2. "Not acknowledged" filter (`currentIncidentState: { isCreatedState: true }`) works in PG!
    let (status_unack, body_unack) = send_router_json(
        &router,
        "/incident/active/get-list",
        &headers,
        &json!({
            "query": {
                "currentIncidentState": { "isCreatedState": true }
            },
            "select": { "_id": true, "title": true }
        }),
    )
    .await?;
    assert_eq!(status_unack, StatusCode::OK, "body: {body_unack}");
    assert_eq!(body_unack["count"], 1);
    assert_eq!(body_unack["data"][0]["_id"], inc_unack.to_string());

    // 3. `/incident/active/count` with the same "Not acknowledged" filter returns 1.
    let (status_cnt, body_cnt) = send_router_json(
        &router,
        "/incident/active/count",
        &headers,
        &json!({
            "query": {
                "currentIncidentState": { "isCreatedState": true }
            }
        }),
    )
    .await?;
    assert_eq!(status_cnt, StatusCode::OK, "body: {body_cnt}");
    assert_eq!(body_cnt["count"], 1);

    // 4. Invalid `currentIncidentStateId` query is refused with 400.
    let (status_bad, body_bad) = send_router_json(
        &router,
        "/incident/active/get-list",
        &headers,
        &json!({
            "query": { "currentIncidentStateId": 12345 }
        }),
    )
    .await?;
    assert_eq!(status_bad, StatusCode::BAD_REQUEST, "body: {body_bad}");

    Ok(())
}

#[test]
fn activity_feeds_follow_up_queues_and_internal_notes_live_pg() -> TestResult {
    on_a_deep_stack(activity_feeds_follow_up_queues_and_internal_notes)
}

async fn activity_feeds_follow_up_queues_and_internal_notes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_ou_jobs_table(&pool).await?;
    let (project_id, user_a, user_b) = seed_project_and_users(&pool).await?;
    let states = seed_states(&pool, project_id).await?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    let service = build_service(&pool, &deps)?;
    let props = owner_props(user_a, project_id);

    // 1. Create Incident -> writes IncidentCreated feed & enqueues RecordCreatedFollowUp.
    let inc = service
        .create_with(
            table("Incident")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "Checkout 502",
                    "description": "Gateway timeout",
                    "incidentSeverityId": states.inc_sev.to_string(),
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let inc_id = inc["_id"].as_str().ok_or("incident _id")?.to_string();

    // Update rootCause + title -> one IncidentUpdated entry that says both, as Node wrote it.
    service
        .update_by(
            table("Incident")?,
            UpdateBy::new(
                obj(json!({ "_id": &inc_id })),
                row(json!({ "rootCause": "Redis OOM", "title": "Checkout 502 (Redis)" })),
                props.clone(),
            ),
        )
        .await?;

    // State transition (immediate feed) + state transition (deferred RecordStateChangeFollowUp).
    service
        .create_with(
            table("IncidentStateTimeline")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &inc_id,
                    "incidentStateId": states.inc_ack.to_string(),
                    "startsAt": (Utc::now() + Duration::seconds(2)).to_rfc3339(),
                })),
                props.clone(),
            ),
        )
        .await?;

    // Only OneUptime's own write - a monitor's evaluation - has its post wait for the job.
    let mut deferred_tl = CreateBy::new(
        row(json!({
            "projectId": project_id.to_string(),
            "incidentId": &inc_id,
            "incidentStateId": states.inc_resolved.to_string(),
            "startsAt": (Utc::now() + Duration::seconds(5)).to_rfc3339(),
        })),
        InteractionProps::root(),
    );
    deferred_tl
        .misc_data_props
        .insert("deferStateChangeFeed".to_string(), json!(true));
    service
        .create_with(table("IncidentStateTimeline")?, deferred_tl)
        .await?;

    // Add owner user -> OwnerUserAdded feed.
    service
        .create_with(
            table("IncidentOwnerUser")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &inc_id,
                    "userId": user_b.to_string(),
                })),
                props.clone(),
            ),
        )
        .await?;

    // Create IncidentInternalNote WITHOUT postedAt -> defaults postedAt & posts PrivateNote feed.
    let inc_note = service
        .create_with(
            table("IncidentInternalNote")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &inc_id,
                    "note": "Restarted Redis primary.",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    assert!(
        inc_note.get("postedAt").is_some_and(|v| !v.is_null()),
        "IncidentInternalNote must default postedAt"
    );

    let inc_feed_types: Vec<String> = sqlx::query_scalar(
        r#"SELECT "incidentFeedEventType" FROM "IncidentFeed"
           WHERE "incidentId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    for expected in [
        "IncidentCreated",
        "IncidentUpdated",
        "IncidentStateChanged",
        "OwnerUserAdded",
        "PrivateNote",
    ] {
        assert!(
            inc_feed_types.iter().any(|t| t == expected),
            "missing IncidentFeed event {expected}; got {inc_feed_types:?}"
        );
    }

    assert!(
        !inc_feed_types.iter().any(|t| t == "RootCause"),
        "an edit of the root cause is told in its IncidentUpdated entry; got {inc_feed_types:?}"
    );
    let updated: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
           WHERE "incidentId" = $1::uuid AND "incidentFeedEventType" = 'IncidentUpdated'
             AND "deletedAt" IS NULL"#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        updated
            .iter()
            .any(|entry| entry.contains("**📄 Root Cause**:\n\nRedis OOM")
                && entry.contains("**Title**:\n\nCheckout 502 (Redis)")),
        "{updated:?}"
    );

    // Verify ou_jobs received RecordCreatedFollowUp AND RecordStateChangeFollowUp.
    let queued_names: Vec<String> = sqlx::query_scalar(
        r#"SELECT "payload"->>'jobName' FROM "ou_jobs" WHERE "queue" = 'RecordCreatedFollowUp'"#,
    )
    .fetch_all(&pool)
    .await?;
    assert!(
        queued_names.iter().any(|n| n == "RecordCreatedFollowUp"),
        "missing RecordCreatedFollowUp job; got {queued_names:?}"
    );
    assert!(
        queued_names
            .iter()
            .any(|n| n == "RecordStateChangeFollowUp"),
        "missing RecordStateChangeFollowUp job; got {queued_names:?}"
    );

    // 2. Alert, IncidentEpisode, AlertEpisode, ScheduledMaintenance, OnCallDutyPolicy feeds
    //    + all 4 remaining internal note tables defaulting postedAt (`#14421` Finding 6)!
    let alert = service
        .create_with(
            table("Alert")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "High CPU",
                    "alertSeverityId": states.alert_sev.to_string(),
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let alert_id = alert["_id"].as_str().ok_or("alert _id")?.to_string();
    let alert_note = service
        .create_with(
            table("AlertInternalNote")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "alertId": &alert_id,
                    "note": "Checked top output.",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    assert!(alert_note.get("postedAt").is_some_and(|v| !v.is_null()));

    let inc_ep = service
        .create_with(
            table("IncidentEpisode")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "EU Cluster Episode",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let inc_ep_id = inc_ep["_id"].as_str().ok_or("inc ep _id")?.to_string();
    let inc_ep_note = service
        .create_with(
            table("IncidentEpisodeInternalNote")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentEpisodeId": &inc_ep_id,
                    "note": "Coordinating fix across 3 services.",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    assert!(inc_ep_note.get("postedAt").is_some_and(|v| !v.is_null()));

    let alert_ep = service
        .create_with(
            table("AlertEpisode")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "CPU Spike Storm",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let alert_ep_id = alert_ep["_id"].as_str().ok_or("alert ep _id")?.to_string();
    let alert_ep_note = service
        .create_with(
            table("AlertEpisodeInternalNote")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "alertEpisodeId": &alert_ep_id,
                    "note": "Grouping noisy CPU alerts.",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    assert!(alert_ep_note.get("postedAt").is_some_and(|v| !v.is_null()));

    let maint = service
        .create_with(
            table("ScheduledMaintenance")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "DB Upgrade",
                    "currentScheduledMaintenanceStateId": states.maint_scheduled.to_string(),
                    "startsAt": Utc::now().to_rfc3339(),
                    "endsAt": (Utc::now() + Duration::hours(1)).to_rfc3339(),
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let maint_id = maint["_id"].as_str().ok_or("maint _id")?.to_string();
    let maint_note = service
        .create_with(
            table("ScheduledMaintenanceInternalNote")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "scheduledMaintenanceId": &maint_id,
                    "note": "Pre-flight snapshot complete.",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    assert!(maint_note.get("postedAt").is_some_and(|v| !v.is_null()));

    let policy = service
        .create_with(
            table("OnCallDutyPolicy")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "name": "Primary SRE",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let policy_id = policy["_id"].as_str().ok_or("policy _id")?.to_string();

    for (feed_tbl, col, rec_id) in [
        ("AlertFeed", "alertId", &alert_id),
        ("IncidentEpisodeFeed", "incidentEpisodeId", &inc_ep_id),
        ("AlertEpisodeFeed", "alertEpisodeId", &alert_ep_id),
        (
            "ScheduledMaintenanceFeed",
            "scheduledMaintenanceId",
            &maint_id,
        ),
        ("OnCallDutyPolicyFeed", "onCallDutyPolicyId", &policy_id),
    ] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)::bigint FROM "{feed_tbl}" WHERE "{col}" = $1::uuid AND "deletedAt" IS NULL"#
        )))
        .bind(rec_id)
        .fetch_one(&pool)
        .await?;
        assert!(count > 0, "expected feed rows in {feed_tbl} for {rec_id}");
    }

    // 3. `StateTimelineEngine::transition_state` writes feed item via `create_state_change_feed_items`.
    let pg_store: Arc<dyn IncidentsStore> = Arc::new(PgIncidentsStore::new(pool.clone()));
    let engine = StateTimelineEngine::new(Arc::clone(&pg_store), Arc::new(SystemClock));
    engine
        .transition_state(
            StateTransitionRequest {
                project_id: project_id.to_string(),
                record_kind: StateTimelineRecordKind::Alert,
                record_id: alert_id.clone(),
                target_state_id: states.alert_ack.to_string(),
                starts_at: Some(Utc::now() + Duration::seconds(3)),
                is_grouping_rule_reopen: false,
                side_effects: StateTransitionSideEffects::default(),
            },
            &props,
        )
        .await?;
    let alert_feed_events: Vec<String> = sqlx::query_scalar(
        r#"SELECT "alertFeedEventType" FROM "AlertFeed" WHERE "alertId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&alert_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        alert_feed_events.iter().any(|e| e == "AlertStateChanged"),
        "expected AlertStateChanged from StateTimelineEngine; got {alert_feed_events:?}"
    );

    // 4. `POST /api/incident-episode-member/add-incidents-to-episode` enqueues `EpisodeMembersAddedPost`.
    let resolver = Arc::new(InMemoryAuthResolver::default());
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        user_a.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        user_a.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_a.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let auth_hdr = format!("Bearer {token}");
    let ep_router = build_router(IncidentsDomainState::new(
        resolver,
        Arc::clone(&pg_store),
        Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        "test-secret",
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    ));
    let proj_str = project_id.to_string();
    let (ep_status, ep_body) = send_router_json(
        &ep_router,
        "/incident-episode-member/add-incidents",
        &[
            ("authorization", auth_hdr.as_str()),
            (HEADER_PROJECT_ID, proj_str.as_str()),
        ],
        &json!({
            "incidentEpisodeId": inc_ep_id,
            "incidentIds": [inc_id]
        }),
    )
    .await?;
    assert_eq!(ep_status, StatusCode::OK, "body: {ep_body}");
    let ep_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "ou_jobs"
           WHERE "queue" = 'RecordCreatedFollowUp'
             AND "payload"->>'jobName' = 'EpisodeMembersAddedPost'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(ep_jobs, 1, "expected EpisodeMembersAddedPost job enqueued");

    Ok(())
}

#[tokio::test]
async fn public_note_approval_hooks_and_step_delete_guard_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_a, user_b) = seed_project_and_users(&pool).await?;
    let states = seed_states(&pool, project_id).await?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    let service = build_service(&pool, &deps)?;
    let props = owner_props(user_a, project_id);

    // Enable incident public note approval on Project and add 1 approval step.
    sqlx::query(
        r#"UPDATE "Project"
           SET "requireApprovalForIncidentPublicNotes" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let step = service
        .create_with(
            table("PublicNoteApprovalStep")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "eventType": "Incident",
                    "order": 1,
                    "name": "Comms Lead",
                    "approverUsers": [{ "_id": user_b.to_string() }],
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let step_id = step["_id"].as_str().ok_or("step _id")?.to_string();

    // Deleting the ONLY step while approval is enabled MUST be refused (`#14406` F1).
    let del_step_err = service
        .delete_by(
            table("PublicNoteApprovalStep")?,
            DeleteBy::new(obj(json!({ "_id": &step_id })), props.clone()),
        )
        .await;
    assert_eq!(
        del_step_err.err(),
        Some(DbError::BadData(
            LAST_APPROVAL_STEP_WHILE_ON_MESSAGE.to_string()
        ))
    );

    // Create a public incident (with notifications disabled) and a private incident.
    let pub_inc = service
        .create_with(
            table("Incident")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "Public Outage",
                    "incidentSeverityId": states.inc_sev.to_string(),
                    "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": false,
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let pub_inc_id = pub_inc["_id"].as_str().ok_or("pub inc _id")?.to_string();

    let priv_inc = service
        .create_with(
            table("Incident")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "Private Incident",
                    "incidentSeverityId": states.inc_sev.to_string(),
                    "isPrivate": true,
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let priv_inc_id = priv_inc["_id"].as_str().ok_or("priv inc _id")?.to_string();

    let priv_ep = service
        .create_with(
            table("IncidentEpisode")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "Private Episode",
                    "isPrivate": true,
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let priv_ep_id = priv_ep["_id"].as_str().ok_or("priv ep _id")?.to_string();

    // 1. Private incident & private episode refuse public notes.
    let priv_inc_err = service
        .create_with(
            table("IncidentPublicNote")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &priv_inc_id,
                    "note": "Should be refused",
                })),
                props.clone(),
            ),
        )
        .await;
    assert_eq!(
        priv_inc_err.err(),
        Some(DbError::BadData(
            PRIVATE_INCIDENT_PUBLIC_NOTE_MESSAGE.to_string()
        ))
    );

    let priv_ep_err = service
        .create_with(
            table("IncidentEpisodePublicNote")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentEpisodeId": &priv_ep_id,
                    "note": "Should be refused",
                })),
                props.clone(),
            ),
        )
        .await;
    assert_eq!(
        priv_ep_err.err(),
        Some(DbError::BadData(
            PRIVATE_EPISODE_PUBLIC_NOTE_MESSAGE.to_string()
        ))
    );

    // 2. Public note on public incident is HELD for approval (`isPublished = false`,
    //    `approvalStatus = 'WaitingForApproval'`, `postedAt` defaulted, subscribers `Skipped`).
    let created_note = service
        .create_with(
            table("IncidentPublicNote")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &pub_inc_id,
                    "note": "We are investigating.",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let note_id = created_note["_id"].as_str().ok_or("note _id")?.to_string();
    assert_eq!(created_note["isPublished"], json!(false));
    assert_eq!(created_note["approvalStatus"], json!("WaitingForApproval"));
    assert!(created_note.get("postedAt").is_some_and(|v| !v.is_null()));
    assert!(created_note.get("approval").is_some_and(|v| !v.is_null()));
    assert_eq!(
        created_note["subscriberNotificationStatusOnNoteCreated"],
        json!("Skipped")
    );

    // 3. Simulate note being published, then edit `note` -> live `note` stays intact while
    //    `pendingNote` holds the proposed edit & `approvalStatus = 'WaitingForApproval'`!
    sqlx::query(
        r#"UPDATE "IncidentPublicNote"
           SET "isPublished" = TRUE, "approvalStatus" = 'Approved', "pendingNote" = NULL
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&note_id)
    .execute(&pool)
    .await?;

    service
        .update_by(
            table("IncidentPublicNote")?,
            UpdateBy::new(
                obj(json!({ "_id": &note_id })),
                row(json!({ "note": "Updated wording pending comms review." })),
                props.clone(),
            ),
        )
        .await?;

    let after_edit = sqlx::query(
        r#"SELECT "note", "pendingNote", "isPublished", "approvalStatus"
           FROM "IncidentPublicNote" WHERE "_id" = $1::uuid"#,
    )
    .bind(&note_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        after_edit.try_get::<String, _>("note")?,
        "We are investigating."
    );
    assert_eq!(
        after_edit
            .try_get::<Option<String>, _>("pendingNote")?
            .as_deref(),
        Some("Updated wording pending comms review.")
    );
    assert!(after_edit.try_get::<bool, _>("isPublished")?);
    assert_eq!(
        after_edit
            .try_get::<Option<String>, _>("approvalStatus")?
            .as_deref(),
        Some("WaitingForApproval")
    );

    // 4. Changing attachments on a published note while approval is on is refused.
    let file_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" (
               "_id", "projectId", "name", "fileType", "file", "slug",
               "isPublic", "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'evidence.txt', 'text/plain', $3, $4, FALSE, 1, NOW(), NOW())"#,
    )
    .bind(file_id)
    .bind(project_id)
    .bind(b"hello".as_slice())
    .bind(format!("f-{}", file_id.simple()))
    .execute(&pool)
    .await?;

    let att_err = service
        .update_by(
            table("IncidentPublicNote")?,
            UpdateBy::new(
                obj(json!({ "_id": &note_id })),
                row(json!({ "attachments": [{ "_id": file_id.to_string() }] })),
                props.clone(),
            ),
        )
        .await;
    assert_eq!(
        att_err.err(),
        Some(DbError::BadData(
            ATTACHMENTS_OF_PUBLISHED_NOTE_MESSAGE.to_string()
        ))
    );

    Ok(())
}

/// What the comment and public note hooks keep between their stages is theirs alone: a write
/// whose own misc data carries their keys changes what its data names, and nothing else.
#[tokio::test]
async fn comment_and_public_note_hook_state_comes_from_the_hooks_never_the_request_live_pg(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_a, _user_b) = seed_project_and_users(&pool).await?;
    let states = seed_states(&pool, project_id).await?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    let service = build_service(&pool, &deps)?;
    let owner_a = owner_props(user_a, project_id);
    let project = project_id.to_string();
    let created_id = |record: &PgRow| -> TestResult<String> {
        Ok(record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("no _id")?
            .to_string())
    };
    let inc_id = created_id(
        &service
            .create_with(
                table("Incident")?,
                CreateBy::new(
                    row(json!({
                        "projectId": &project,
                        "title": "Checkout down",
                        "incidentSeverityId": states.inc_sev.to_string(),
                    })),
                    owner_a.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let comment_id = created_id(
        &service
            .create_with(
                table("IncidentPostmortemComment")?,
                CreateBy::new(
                    row(json!({"projectId": &project, "incidentId": &inc_id, "note": "Disk filled up"})),
                    owner_a.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let note_id = created_id(
        &service
            .create_with(
                table("IncidentPublicNote")?,
                CreateBy::new(
                    row(json!({"projectId": &project, "incidentId": &inc_id, "note": "Investigating"})),
                    owner_a.clone(),
                ),
            )
            .await?
            .record,
    )?;

    // The comment's mentions marked told by OneUptime, as its job does, with the comment hook's
    // key in the write's misc data: what the comment says, and who resolved it, stay as they were.
    let mut marked = UpdateBy::new(
        obj(json!({"_id": &comment_id})),
        row(json!({"isMentionNotificationPending": false})),
        InteractionProps::root(),
    );
    marked.misc_data_props = obj(json!({
        "__ou_postmortem_comment_stamps": {"note": "Planted", "resolvedByUserId": user_a.to_string()}
    }));
    service
        .update_by(table("IncidentPostmortemComment")?, marked)
        .await?;
    let (said, pending, resolved_by): (String, Option<bool>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "note", "isMentionNotificationPending", "resolvedByUserId" FROM "IncidentPostmortemComment" WHERE "_id" = $1::uuid"#,
    )
    .bind(&comment_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (said.as_str(), pending, resolved_by),
        ("Disk filled up", Some(false), None)
    );

    // The public note's time changed by the project's owner, with the approval hook's key: its
    // words, its approval and whether it is published stay as they were.
    let before: (String, Option<String>, Option<bool>) = sqlx::query_as(
        r#"SELECT "note", "approvalStatus", "isPublished" FROM "IncidentPublicNote" WHERE "_id" = $1::uuid"#,
    )
    .bind(&note_id)
    .fetch_one(&pool)
    .await?;
    let mut moved = UpdateBy::new(
        obj(json!({"_id": &note_id})),
        row(json!({"postedAt": "2030-01-01T00:00:00.000Z"})),
        owner_a.clone(),
    );
    moved.misc_data_props = obj(json!({
        "__ou_public_note_approval_update": {
            "columns": {"note": "Planted", "approvalStatus": "Approved", "isPublished": true}
        }
    }));
    assert_eq!(
        service
            .update_by(table("IncidentPublicNote")?, moved)
            .await?,
        1
    );
    let after: (String, Option<String>, Option<bool>) = sqlx::query_as(
        r#"SELECT "note", "approvalStatus", "isPublished" FROM "IncidentPublicNote" WHERE "_id" = $1::uuid"#,
    )
    .bind(&note_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after, before);
    let posted_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "postedAt" FROM "IncidentPublicNote" WHERE "_id" = $1::uuid"#)
            .bind(&note_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        posted_at.map(|at| at.to_rfc3339()),
        Some("2030-01-01T00:00:00+00:00".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn postmortem_hooks_versions_comments_action_items_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_a, user_b) = seed_project_and_users(&pool).await?;
    let outsider = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'outsider@other.test', 'Outsider', $2, NOW(), NOW())"#,
    )
    .bind(outsider)
    .bind(format!("u-{}", outsider.simple()))
    .execute(&pool)
    .await?;

    let states = seed_states(&pool, project_id).await?;
    let deps = IncidentsHookDeps::default()
        .with_postgres(pool.clone())
        .with_postmortem_markdown_reader(Arc::new(|_inc_id| {
            Box::pin(async {
                Ok(Some(
                    "# Live Yjs Postmortem\n\nRoot cause verified.".to_string(),
                ))
            })
        }));
    let service = build_service(&pool, &deps)?;
    let owner_a = owner_props(user_a, project_id);
    let member_b = member_props(user_b, project_id);

    let inc = service
        .create_with(
            table("Incident")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "Postmortem Test Incident",
                    "incidentSeverityId": states.inc_sev.to_string(),
                })),
                owner_a.clone(),
            ),
        )
        .await?
        .record;
    let inc_id = inc["_id"].as_str().ok_or("inc _id")?.to_string();

    // 1. IncidentPostmortemVersion populates non-NULL live markdown!
    let ver = service
        .create_with(
            table("IncidentPostmortemVersion")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &inc_id,
                    "kind": "Saved",
                    "name": "Initial Draft",
                })),
                owner_a.clone(),
            ),
        )
        .await?
        .record;
    assert_eq!(
        ver["markdown"],
        json!("# Live Yjs Postmortem\n\nRoot cause verified.")
    );

    // 2. IncidentPostmortemComment: mentions filtered to accepted project members (excluding author),
    //    sets isMentionNotificationPending = true, author-only edit, resolve/unresolve, thread depth.
    let comment = service
        .create_with(
            table("IncidentPostmortemComment")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &inc_id,
                    "note": "Hey @Bob check timeline",
                    "mentionedUserIds": [
                        user_b.to_string(),
                        user_a.to_string(),
                        outsider.to_string(),
                    ],
                })),
                owner_a.clone(),
            ),
        )
        .await?
        .record;
    let comment_id = comment["_id"].as_str().ok_or("comment _id")?.to_string();
    assert_eq!(comment["mentionedUserIds"], json!([user_b.to_string()]));
    assert_eq!(comment["notifiedUserIds"], json!([]));
    assert_eq!(comment["isMentionNotificationPending"], json!(true));

    // Reply to root comment succeeds, reply to reply is refused!
    let reply = service
        .create_with(
            table("IncidentPostmortemComment")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &inc_id,
                    "threadId": &comment_id,
                    "note": "On it!",
                })),
                member_b.clone(),
            ),
        )
        .await?
        .record;
    let reply_id = reply["_id"].as_str().ok_or("reply _id")?.to_string();

    let nested_err = service
        .create_with(
            table("IncidentPostmortemComment")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &inc_id,
                    "threadId": &reply_id,
                    "note": "Nested reply must fail",
                })),
                owner_a.clone(),
            ),
        )
        .await;
    assert!(matches!(nested_err, Err(DbError::BadData(_))));

    // Bob cannot edit Alice's comment body, nor delete Alice's comment (ProjectMember != Admin).
    let bob_edit_err = service
        .update_by(
            table("IncidentPostmortemComment")?,
            UpdateBy::new(
                obj(json!({ "_id": &comment_id })),
                row(json!({ "note": "Hijacked" })),
                member_b.clone(),
            ),
        )
        .await;
    assert!(matches!(bob_edit_err, Err(DbError::NotAuthorized(_))));

    let bob_del_err = service
        .delete_by(
            table("IncidentPostmortemComment")?,
            DeleteBy::new(obj(json!({ "_id": &comment_id })), member_b.clone()),
        )
        .await;
    assert!(matches!(bob_del_err, Err(DbError::NotAuthorized(_))));

    // Alice edits her own comment -> stamps `editedAt`, and resolves -> stamps `resolvedAt`/`resolvedByUserId`.
    service
        .update_by(
            table("IncidentPostmortemComment")?,
            UpdateBy::new(
                obj(json!({ "_id": &comment_id })),
                row(json!({ "note": "Updated note", "isResolved": true })),
                owner_a.clone(),
            ),
        )
        .await?;
    let updated_comment = sqlx::query(
        r#"SELECT "editedAt", "resolvedAt", "resolvedByUserId"
           FROM "IncidentPostmortemComment" WHERE "_id" = $1::uuid"#,
    )
    .bind(&comment_id)
    .fetch_one(&pool)
    .await?;
    assert!(updated_comment
        .try_get::<Option<chrono::DateTime<Utc>>, _>("editedAt")?
        .is_some());
    assert!(updated_comment
        .try_get::<Option<chrono::DateTime<Utc>>, _>("resolvedAt")?
        .is_some());
    assert_eq!(
        updated_comment.try_get::<Option<Uuid>, _>("resolvedByUserId")?,
        Some(user_a)
    );

    // 3. IncidentPostmortemActionItem: create + close stamps closedAt/closedByUserId + IncidentFeed.
    let item = service
        .create_with(
            table("IncidentPostmortemActionItem")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &inc_id,
                    "title": "Add circuit breaker",
                })),
                owner_a.clone(),
            ),
        )
        .await?
        .record;
    let item_id = item["_id"].as_str().ok_or("action item _id")?.to_string();

    service
        .update_by(
            table("IncidentPostmortemActionItem")?,
            UpdateBy::new(
                obj(json!({ "_id": &item_id })),
                row(json!({ "status": "Done" })),
                owner_a.clone(),
            ),
        )
        .await?;
    let closed_row = sqlx::query(
        r#"SELECT "closedAt", "closedByUserId" FROM "IncidentPostmortemActionItem" WHERE "_id" = $1::uuid"#,
    )
    .bind(&item_id)
    .fetch_one(&pool)
    .await?;
    assert!(closed_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("closedAt")?
        .is_some());
    assert_eq!(
        closed_row.try_get::<Option<Uuid>, _>("closedByUserId")?,
        Some(user_a)
    );

    let pm_feeds: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "IncidentFeed"
           WHERE "incidentId" = $1::uuid AND "incidentFeedEventType" = 'PostmortemNote' AND "deletedAt" IS NULL"#,
    )
    .bind(&inc_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        pm_feeds >= 2,
        "expected PostmortemNote feeds for action item create & status update"
    );

    Ok(())
}

#[tokio::test]
async fn delete_hooks_state_timelines_records_monitors_policies_schedules_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_a, _) = seed_project_and_users(&pool).await?;
    let states = seed_states(&pool, project_id).await?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    let service = build_service(&pool, &deps)?;
    let props = owner_props(user_a, project_id);

    // 1. State timeline delete guard & neighbour re-stitching on IncidentStateTimeline
    //    (shared helper covers all 5 tables).
    let inc_tl_test = service
        .create_with(
            table("Incident")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "Timeline Test",
                    "incidentSeverityId": states.inc_sev.to_string(),
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let inc_tl_id = inc_tl_test["_id"].as_str().ok_or("inc _id")?.to_string();

    let first_tl_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&inc_tl_id)
    .fetch_one(&pool)
    .await
    .map_err(|e| format!("first_tl_id query: {e}"))?;

    // Refuses deleting sole timeline row!
    let sole_err = service
        .delete_by(
            table("IncidentStateTimeline")?,
            DeleteBy::new(
                obj(json!({ "_id": first_tl_id.to_string() })),
                props.clone(),
            ),
        )
        .await;
    assert_eq!(
        sole_err.err(),
        Some(DbError::BadData(
            only_state_delete_message(StateTimelineRecordKind::Incident).to_string()
        ))
    );

    // Add Acknowledged row then delete it -> reverts incident current state back to Created & clears first row's endsAt!
    let ack_tl = service
        .create_with(
            table("IncidentStateTimeline")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": &inc_tl_id,
                    "incidentStateId": states.inc_ack.to_string(),
                    "startsAt": (Utc::now() + Duration::seconds(5)).to_rfc3339(),
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let ack_tl_id = ack_tl["_id"].as_str().ok_or("ack tl _id")?.to_string();
    service
        .delete_by(
            table("IncidentStateTimeline")?,
            DeleteBy::new(obj(json!({ "_id": &ack_tl_id })), props.clone()),
        )
        .await?;
    let reverted_state: Uuid = sqlx::query_scalar(
        r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1::uuid"#,
    )
    .bind(&inc_tl_id)
    .fetch_one(&pool)
    .await
    .map_err(|e| format!("reverted_state: {e}"))?;
    assert_eq!(reverted_state, states.inc_created);
    let first_ends_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "endsAt" FROM "IncidentStateTimeline" WHERE "_id" = $1"#)
            .bind(first_tl_id)
            .fetch_one(&pool)
            .await
            .map_err(|e| format!("first_ends_at: {e}"))?;
    assert!(
        first_ends_at.is_none(),
        "predecessor endsAt should reopen to NULL"
    );

    // 2. Incident delete restores paused monitor, recounts episode, and cancels active on-call run.
    let mon_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "disableActiveMonitoringBecauseOfManualIncident",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Mon A', $3, 'API', $4, TRUE, NOW(), NOW())"#,
    )
    .bind(mon_inc)
    .bind(project_id)
    .bind(format!("m-{}", mon_inc.simple()))
    .bind(states.mon_offline)
    .execute(&pool)
    .await?;

    let ep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" (
               "_id", "version", "projectId", "title", "currentIncidentStateId",
               "incidentCount", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Ep 1', $3, 1, NOW(), NOW())"#,
    )
    .bind(ep_id)
    .bind(project_id)
    .bind(states.inc_created)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1::uuid, $2)"#,
    )
    .bind(&inc_tl_id)
    .bind(mon_inc)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Incident" SET "incidentEpisodeId" = $1 WHERE "_id" = $2::uuid"#)
        .bind(ep_id)
        .bind(&inc_tl_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeMember" (
               "_id", "version", "projectId", "incidentEpisodeId", "incidentId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4::uuid, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ep_id)
    .bind(&inc_tl_id)
    .execute(&pool)
    .await?;

    let inc_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "version", "projectId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3::uuid, 'Executing', 'Paging', 'Incident Created', NOW(), NOW())"#,
    )
    .bind(inc_run_id)
    .bind(project_id)
    .bind(&inc_tl_id)
    .execute(&pool)
    .await?;

    service
        .delete_by(
            table("Incident")?,
            DeleteBy::new(obj(json!({ "_id": &inc_tl_id })), props.clone()),
        )
        .await?;

    let mon_row = sqlx::query(
        r#"SELECT "disableActiveMonitoringBecauseOfManualIncident", "currentMonitorStatusId"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_inc)
    .fetch_one(&pool)
    .await
    .map_err(|e| format!("mon_row: {e}"))?;
    assert!(!mon_row.try_get::<bool, _>("disableActiveMonitoringBecauseOfManualIncident")?);
    assert_eq!(
        mon_row.try_get::<Uuid, _>("currentMonitorStatusId")?,
        states.mon_op
    );

    let recounted_ep: i32 =
        sqlx::query_scalar(r#"SELECT "incidentCount" FROM "IncidentEpisode" WHERE "_id" = $1"#)
            .bind(ep_id)
            .fetch_one(&pool)
            .await
            .map_err(|e| format!("recounted_ep: {e}"))?;
    assert_eq!(
        recounted_ep, 0,
        "episode incidentCount must recount down to 0"
    );

    let active_inc_runs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
           WHERE "_id" = $1
             AND "status" IN ('Scheduled', 'Started', 'Executing', 'Waiting')
             AND "deletedAt" IS NULL"#,
    )
    .bind(inc_run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        active_inc_runs, 0,
        "deleting incident must leave zero active on-call execution logs"
    );

    // 3. ScheduledMaintenance delete restores paused monitor.
    let mon_maint = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Mon Maint', $3, 'API', $4, TRUE, NOW(), NOW())"#,
    )
    .bind(mon_maint)
    .bind(project_id)
    .bind(format!("m-{}", mon_maint.simple()))
    .bind(states.mon_offline)
    .execute(&pool)
    .await?;
    let maint = service
        .create_with(
            table("ScheduledMaintenance")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "Delete Maint Test",
                    "currentScheduledMaintenanceStateId": states.maint_ongoing.to_string(),
                    "startsAt": Utc::now().to_rfc3339(),
                    "endsAt": (Utc::now() + Duration::hours(1)).to_rfc3339(),
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let maint_id = maint["_id"].as_str().ok_or("maint _id")?.to_string();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId") VALUES ($1::uuid, $2)"#,
    )
    .bind(&maint_id)
    .bind(mon_maint)
    .execute(&pool)
    .await?;

    service
        .delete_by(
            table("ScheduledMaintenance")?,
            DeleteBy::new(obj(json!({ "_id": &maint_id })), props.clone()),
        )
        .await?;
    let mon_maint_row = sqlx::query(
        r#"SELECT "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "currentMonitorStatusId"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_maint)
    .fetch_one(&pool)
    .await?;
    assert!(!mon_maint_row
        .try_get::<bool, _>("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent")?);
    assert_eq!(
        mon_maint_row.try_get::<Uuid, _>("currentMonitorStatusId")?,
        states.mon_op
    );

    // 4. OnCallDutyPolicy: refuse deleting/archiving last active policy when switch is on;
    //    cancel active runs & close open time logs on delete!
    let pol1 = service
        .create_with(
            table("OnCallDutyPolicy")?,
            CreateBy::new(
                row(json!({ "projectId": project_id.to_string(), "name": "Policy 1" })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let pol1_id = pol1["_id"].as_str().ok_or("pol1 _id")?.to_string();

    sqlx::query(
        r#"UPDATE "Project" SET "requireOnCallPolicyWhenDeclaringIncident" = TRUE WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let archive_last = service
        .update_by(
            table("OnCallDutyPolicy")?,
            UpdateBy::new(
                obj(json!({ "_id": &pol1_id })),
                row(json!({ "isArchived": true })),
                props.clone(),
            ),
        )
        .await;
    assert_eq!(
        archive_last.err(),
        Some(DbError::BadData(
            LAST_ACTIVE_ON_CALL_POLICY_MESSAGE.to_string()
        ))
    );

    let delete_last = service
        .delete_by(
            table("OnCallDutyPolicy")?,
            DeleteBy::new(obj(json!({ "_id": &pol1_id })), props.clone()),
        )
        .await;
    assert_eq!(
        delete_last.err(),
        Some(DbError::BadData(
            LAST_ACTIVE_ON_CALL_POLICY_MESSAGE.to_string()
        ))
    );

    // Add second active policy, seed open time log + active execution run on pol1, then delete pol1.
    let pol2 = service
        .create_with(
            table("OnCallDutyPolicy")?,
            CreateBy::new(
                row(json!({ "projectId": project_id.to_string(), "name": "Policy 2" })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let pol2_id = pol2["_id"].as_str().ok_or("pol2 _id")?.to_string();

    let pol1_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "version", "projectId", "onCallDutyPolicyId",
               "status", "statusMessage", "userNotificationEventType",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3::uuid, 'Executing', 'Paging', 'Incident Created', NOW(), NOW())"#,
    )
    .bind(pol1_run)
    .bind(project_id)
    .bind(&pol1_id)
    .execute(&pool)
    .await?;

    let pol1_tlog = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" (
               "_id", "version", "projectId", "onCallDutyPolicyId", "userId",
               "startsAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3::uuid, $4, NOW(), NOW(), NOW())"#,
    )
    .bind(pol1_tlog)
    .bind(project_id)
    .bind(&pol1_id)
    .bind(user_a)
    .execute(&pool)
    .await?;

    service
        .delete_by(
            table("OnCallDutyPolicy")?,
            DeleteBy::new(obj(json!({ "_id": &pol1_id })), props.clone()),
        )
        .await?;

    let active_pol1_runs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
           WHERE "_id" = $1
             AND "status" IN ('Scheduled', 'Started', 'Executing', 'Waiting')
             AND "deletedAt" IS NULL"#,
    )
    .bind(pol1_run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        active_pol1_runs, 0,
        "deleting on-call policy must leave zero active execution logs"
    );

    let pol1_tlog_end: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "endsAt" FROM "OnCallDutyPolicyTimeLog" WHERE "_id" = $1"#)
            .bind(pol1_tlog)
            .fetch_one(&pool)
            .await?;
    assert!(
        pol1_tlog_end.is_some(),
        "policy delete must close open OnCallDutyPolicyTimeLog stint"
    );

    // 5. `execute_pending_runs` stops an Executing run whose policy was deleted directly in PG!
    let orphan_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "version", "projectId", "onCallDutyPolicyId",
               "status", "statusMessage", "userNotificationEventType",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3::uuid, 'Executing', 'Paging', 'Incident Created', NOW(), NOW())"#,
    )
    .bind(orphan_run)
    .bind(project_id)
    .bind(&pol2_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "OnCallDutyPolicy" SET "deletedAt" = NOW() WHERE "_id" = $1::uuid"#)
        .bind(&pol2_id)
        .execute(&pool)
        .await?;

    let cache = LocalCacheBackend::new(128);
    let cfg = RunMessageConfig::default();
    let summary = execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None)),
            dispatcher: Arc::new(UndeliveredNotificationDispatcher),
            run_message_config: &cfg,
        },
        Utc::now(),
        &|| false,
    )
    .await
    .map_err(|e| format!("execute_pending_runs: {e}"))?;
    assert_eq!(summary.ended, 1);
    let orphan_row = sqlx::query(
        r#"SELECT "status", "statusMessage" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(orphan_run)
    .fetch_one(&pool)
    .await
    .map_err(|e| format!("orphan_row: {e}"))?;
    assert_eq!(
        orphan_row.try_get::<String, _>("status")?,
        "Execution Completed"
    );
    assert_eq!(
        orphan_row.try_get::<String, _>("statusMessage")?,
        POLICY_DELETED_STOPPED_MESSAGE
    );

    // 6. OnCallDutyPolicySchedule delete closes open time logs & soft-deletes calendar feeds.
    let sched = service
        .create_with(
            table("OnCallDutyPolicySchedule")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "name": "Primary Rotation",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let sched_id = sched["_id"].as_str().ok_or("sched _id")?.to_string();
    let tlog_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" (
               "_id", "version", "projectId", "onCallDutyPolicyScheduleId", "userId",
               "startsAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3::uuid, $4, NOW(), NOW(), NOW())"#,
    )
    .bind(tlog_id)
    .bind(project_id)
    .bind(&sched_id)
    .bind(user_a)
    .execute(&pool)
    .await?;
    let cal_feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleCalendarFeed" (
               "_id", "version", "projectId", "onCallDutyPolicyScheduleId", "tokenHash",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3::uuid, 'hash-1', NOW(), NOW())"#,
    )
    .bind(cal_feed_id)
    .bind(project_id)
    .bind(&sched_id)
    .execute(&pool)
    .await?;

    // The on-call user groups that follow the schedule - one only it, one it
    // and another - are due once it is gone, though their links cascade away.
    let other_sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Secondary Rotation', $3, NOW(), NOW())"#,
    )
    .bind(other_sched_id)
    .bind(project_id)
    .bind(format!("secondary-{other_sched_id}"))
    .execute(&pool)
    .await?;
    let mut user_groups = Vec::new();
    for (group_id, schedules) in [
        ("S0ONLY", vec![sched_id.clone()]),
        ("S0BOTH", vec![sched_id.clone(), other_sched_id.to_string()]),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserGroup" ("_id", "version", "projectId", "workspaceType", "workspaceGroupId",
                   "nextSyncAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Slack', $3, NOW() + INTERVAL '10 minutes', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(group_id)
        .execute(&pool)
        .await?;
        for schedule in schedules {
            sqlx::query(
                r#"INSERT INTO "WorkspaceUserGroupOnCallDutyPolicySchedule" ("workspaceUserGroupId", "onCallDutyPolicyScheduleId")
                   VALUES ($1, $2::uuid)"#,
            )
            .bind(id)
            .bind(schedule)
            .execute(&pool)
            .await?;
        }
        user_groups.push(id);
    }

    service
        .delete_by(
            table("OnCallDutyPolicySchedule")?,
            DeleteBy::new(obj(json!({ "_id": &sched_id })), props),
        )
        .await?;

    let due: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "WorkspaceUserGroup" WHERE "_id" = ANY($1) AND "nextSyncAt" <= NOW()"#,
    )
    .bind(&user_groups)
    .fetch_one(&pool)
    .await?;
    assert_eq!(due, 2, "the user groups that followed the schedule are due");

    let tlog_end: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "endsAt" FROM "OnCallDutyPolicyTimeLog" WHERE "_id" = $1"#)
            .bind(tlog_id)
            .fetch_one(&pool)
            .await
            .map_err(|e| format!("tlog_end: {e}"))?;
    assert!(
        tlog_end.is_some(),
        "schedule delete must close open time log"
    );

    let active_cal_feeds: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleCalendarFeed"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(cal_feed_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        active_cal_feeds, 0,
        "schedule delete must remove or soft-delete calendar feed"
    );

    Ok(())
}

/// Regression test for E2E `HuntressIncidents.spec.ts:512` & `MonitorIncidentOnCall.spec.ts:421`:
/// Paging a responder who has a verified email on a server WITHOUT SMTP configured MUST:
/// - mark `OnCallDutyPolicyExecutionLogTimeline.status = "Notification Sent"` ("Alert Sent")
/// - keep `OnCallDutyPolicyExecutionLog.status = "Executing"` (waiting for acknowledgement)
/// - record `UserOnCallLogTimeline.status = "Error"` with the unconfigured email error
/// - create an `EmailLog` row for that user & incident
/// Meanwhile, paging a responder with NO verified notification methods STILL fails to `"Error"`
/// and ends the execution log as `ExecutionCompletedNoOneNotified`.
#[tokio::test]
async fn incident_paging_without_smtp_marks_notification_sent_and_records_email_error() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_a, user_b) = seed_project_and_users(&pool).await?;
    let states = seed_states(&pool, project_id).await?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    let service = build_service(&pool, &deps)?;
    let props = owner_props(user_a, project_id);

    // Real MailService with NO server SMTP configured (`ServerEmailEnvironmentReading::default()`),
    // matching CI Docker Compose.
    let email_store = Arc::new(PgEmailStore::new(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))));
    let mail_service = Arc::new(MailService::new(
        email_store,
        Arc::new(ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(128)),
            EgressPolicy::new(false),
        )),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test".to_string(),
    ));
    let dispatcher = Arc::new(LiveNotificationDispatcher::new(
        pool.clone(),
        Some(mail_service),
        Arc::new(InMemoryTwilioAccounts::new()),
        "test-secret",
        None,
    ));
    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None));
    let engine = EscalationEngine::new(oncall_store, dispatcher, Arc::new(SystemClock));

    // Verified email + immediate incident notification rule for user_a; NO methods for user_b.
    let user_email_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" (
               "_id", "projectId", "userId", "email", "verificationCode", "isVerified",
               "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, 'alice-oncall@acme.test', '123456', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(user_email_id)
    .bind(project_id)
    .bind(user_a)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" (
               "_id", "projectId", "userId", "ruleType", "incidentSeverityId",
               "userEmailId", "notifyAfterMinutes", "isOptOut",
               "version", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, 'When incident on-call policy is executed', $4,
               $5, 0, FALSE, 1, NOW(), NOW()
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_a)
    .bind(states.inc_sev)
    .bind(user_email_id)
    .execute(&pool)
    .await?;

    // Policy A -> pages user_a (has verified email, no SMTP on server).
    let policy_a = service
        .create_with(
            table("OnCallDutyPolicy")?,
            CreateBy::new(
                row(json!({ "projectId": project_id.to_string(), "name": "Policy A" })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let policy_a_id = policy_a["_id"].as_str().ok_or("policy_a _id")?.to_string();
    let rule_a = service
        .create_with(
            table("OnCallDutyPolicyEscalationRule")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "onCallDutyPolicyId": &policy_a_id,
                    "name": "Level 1",
                    "order": 1,
                    "escalateAfterInMinutes": 15,
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let rule_a_id = rule_a["_id"].as_str().ok_or("rule_a _id")?.to_string();
    service
        .create_with(
            table("OnCallDutyPolicyEscalationRuleUser")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "onCallDutyPolicyId": &policy_a_id,
                    "onCallDutyPolicyEscalationRuleId": &rule_a_id,
                    "userId": user_a.to_string(),
                })),
                props.clone(),
            ),
        )
        .await?;

    let inc_a = service
        .create_with(
            table("Incident")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "title": "Monitor Offline Without SMTP",
                    "incidentSeverityId": states.inc_sev.to_string(),
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let inc_a_id = inc_a["_id"].as_str().ok_or("inc_a _id")?.to_string();

    let (run_a, outcome_a) = engine
        .start_execution(StartExecutionRequest {
            project_id: project_id.to_string(),
            on_call_duty_policy_id: policy_a_id.clone(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: inc_a_id.clone(),
            trigger_title: "Monitor Offline Without SMTP".to_string(),
            is_test_page: false,
        })
        .await?;
    assert_eq!(run_a.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(outcome_a.paged_user_ids, vec![user_a.to_string()]);

    let (exec_tl_status, exec_tl_msg): (String, String) = sqlx::query_as(
        r#"SELECT "status", "statusMessage"
           FROM "OnCallDutyPolicyExecutionLogTimeline"
           WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid
             AND "alertSentToUserId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(&run_a.id)
    .bind(user_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exec_tl_status, "Notification Sent");
    assert_eq!(exec_tl_msg, ON_CALL_PAGE_SENT_STATUS_MESSAGE);

    let uocl_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "UserOnCallLog"
           WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid
             AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(&run_a.id)
    .bind(user_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(uocl_status, "Completed");

    let (uocl_tl_status, uocl_tl_msg): (String, String) = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid
             AND "userId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(&run_a.id)
    .bind(user_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(uocl_tl_status, "Error");
    assert!(
        !uocl_tl_msg.trim().is_empty(),
        "expected email error reason on UserOnCallLogTimeline"
    );

    let (email_to, email_status): (String, String) = sqlx::query_as(
        r#"SELECT "toEmail", "status" FROM "EmailLog"
           WHERE "projectId" = $1 AND "incidentId" = $2::uuid
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(&inc_a_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(email_to, "alice-oncall@acme.test");
    assert_eq!(email_status, "Error");

    // Policy B -> pages user_b who has NO verified methods at all -> must still fail cleanly!
    let policy_b = service
        .create_with(
            table("OnCallDutyPolicy")?,
            CreateBy::new(
                row(json!({ "projectId": project_id.to_string(), "name": "Policy B" })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let policy_b_id = policy_b["_id"].as_str().ok_or("policy_b _id")?.to_string();
    let rule_b = service
        .create_with(
            table("OnCallDutyPolicyEscalationRule")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "onCallDutyPolicyId": &policy_b_id,
                    "name": "Level 1",
                    "order": 1,
                    "escalateAfterInMinutes": 15,
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let rule_b_id = rule_b["_id"].as_str().ok_or("rule_b _id")?.to_string();
    service
        .create_with(
            table("OnCallDutyPolicyEscalationRuleUser")?,
            CreateBy::new(
                row(json!({
                    "projectId": project_id.to_string(),
                    "onCallDutyPolicyId": &policy_b_id,
                    "onCallDutyPolicyEscalationRuleId": &rule_b_id,
                    "userId": user_b.to_string(),
                })),
                props,
            ),
        )
        .await?;

    let (run_b, outcome_b) = engine
        .start_execution(StartExecutionRequest {
            project_id: project_id.to_string(),
            on_call_duty_policy_id: policy_b_id,
            record_kind: TriggeredRecordKind::Incident,
            record_id: inc_a_id,
            trigger_title: "Unreachable Responder".to_string(),
            is_test_page: false,
        })
        .await?;
    assert_eq!(
        run_b.status,
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified
    );
    assert!(outcome_b.paged_user_ids.is_empty());

    let exec_tl_b_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
           WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid
             AND "alertSentToUserId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(&run_b.id)
    .bind(user_b)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exec_tl_b_status, "Error");

    Ok(())
}
