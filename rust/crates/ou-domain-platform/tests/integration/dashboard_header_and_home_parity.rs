//! Live PostgreSQL parity integration tests for `POST /api/dashboard/header-counts`
//! and `POST /api/dashboard/home-overview` (`#14421` Finding 1, `#14407` #2 item 21).
use crate::common;
use crate::common::{member_headers, send_json, user_headers, TestResult};
use axum::http::{Method, StatusCode};
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_db_pg::{
    find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_domain_platform::{build_api_router, PlatformAuth};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const ENTERPRISE_MONTHLY_PLAN_ID: &str = "plan_enterprise_monthly";

fn test_subscription_plans() -> Vec<SubscriptionPlan> {
    vec![SubscriptionPlan {
        name: "Enterprise".to_string(),
        monthly_plan_id: ENTERPRISE_MONTHLY_PLAN_ID.to_string(),
        yearly_plan_id: "plan_enterprise_yearly".to_string(),
    }]
}

fn pg_router(pool: sqlx::PgPool) -> axum::Router {
    let config = PlatformConfig::default().with_subscription_plans(test_subscription_plans());
    let pg_store = Arc::new(PgPlatformStore::new(pool, &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ));
    common::router(state)
}

async fn insert_project(pool: &sqlx::PgPool, id: Uuid, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug",
               "paymentProviderPlanId", "paymentProviderSubscriptionStatus",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, 'active', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .bind(ENTERPRISE_MONTHLY_PLAN_ID)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_user(pool: &sqlx::PgPool, id: Uuid, email: &str, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(email)
    .bind(name)
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

/// An AI insight of each status there is, named after it.
async fn insert_insights(pool: &sqlx::PgPool, project_id: Uuid) -> TestResult {
    for status in [
        "Detected",
        "ActionRequired",
        "FixOpened",
        "Resolved",
        "Dismissed",
    ] {
        sqlx::query(
            r#"INSERT INTO "AIInsight" (
                   "version", "projectId", "insightType", "status", "severity", "fingerprint",
                   "title", "detailMarkdown", "firstSeenAt", "lastSeenAt"
               ) VALUES (1, $1, 'TraceLatencyRegression', $2, 'High', $2, $3, 'Details', NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(status)
        .bind(format!("Latency jump: {status}"))
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn header_counts_live_pg_full_parity_and_rbac() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let router = pg_router(pool.clone());

    let proj_a = Uuid::new_v4();
    let proj_b = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let limited_id = Uuid::new_v4();
    insert_project(&pool, proj_a, "Alpha").await?;
    insert_project(&pool, proj_b, "Beta").await?;
    insert_user(&pool, owner_id, "owner@alpha.test", "Alice Owner").await?;
    insert_user(&pool, limited_id, "limited@alpha.test", "Liam Limited").await?;

    // Seed states & severities in both projects.
    let inc_created_a = Uuid::new_v4();
    let inc_ack_a = Uuid::new_v4();
    let inc_res_a = Uuid::new_v4();
    let inc_created_b = Uuid::new_v4();
    for (sid, pid, name, order, is_c, is_a, is_r) in [
        (inc_created_a, proj_a, "Created", 1, true, false, false),
        (inc_ack_a, proj_a, "Acknowledged", 2, false, true, false),
        (inc_res_a, proj_a, "Resolved", 3, false, false, true),
        (inc_created_b, proj_b, "Created", 1, true, false, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, $7, $8, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(pid)
        .bind(name)
        .bind(format!("is-{}", sid.simple()))
        .bind(order)
        .bind(is_c)
        .bind(is_a)
        .bind(is_r)
        .execute(&pool)
        .await?;
    }
    let inc_sev_a = Uuid::new_v4();
    let inc_sev_b = Uuid::new_v4();
    for (sev_id, pid) in [(inc_sev_a, proj_a), (inc_sev_b, proj_b)] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1, NOW(), NOW())"#,
        )
        .bind(sev_id)
        .bind(pid)
        .bind(format!("isev-{}", sev_id.simple()))
        .execute(&pool)
        .await?;
    }

    // 2 created incidents in proj_a, 1 acknowledged (not counted by header Created badge),
    // 1 resolved, and 1 created in proj_b -> total 3 created across A + B.
    for (pid, state_id, sev_id, title, num) in [
        (proj_a, inc_created_a, inc_sev_a, "DB down", 1),
        (proj_a, inc_created_a, inc_sev_a, "API 500", 2),
        (proj_a, inc_ack_a, inc_sev_a, "Acked inc", 3),
        (proj_a, inc_res_a, inc_sev_a, "Done inc", 4),
        (proj_b, inc_created_b, inc_sev_b, "Beta outage", 1),
    ] {
        let id = Uuid::new_v4();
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
        .bind(state_id)
        .bind(sev_id)
        .bind(num)
        .bind(format!("#{num}"))
        .execute(&pool)
        .await?;
    }

    // Alerts: 1 created + 1 resolved in proj_a.
    let alert_created_a = Uuid::new_v4();
    let alert_res_a = Uuid::new_v4();
    let alert_sev_a = Uuid::new_v4();
    for (sid, name, order, is_c, is_r) in [
        (alert_created_a, "Triggered", 1, true, false),
        (alert_res_a, "Resolved", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" (
                   "_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isResolvedState", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, '#f59e0b', $4, $5, $6, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(proj_a)
        .bind(name)
        .bind(order)
        .bind(is_c)
        .bind(is_r)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'High', $3, '#f97316', 1, NOW(), NOW())"#,
    )
    .bind(alert_sev_a)
    .bind(proj_a)
    .bind(format!("asev-{}", alert_sev_a.simple()))
    .execute(&pool)
    .await?;

    for (sid, title, num) in [
        (alert_created_a, "CPU spike", 1),
        (alert_res_a, "Old CPU", 2),
    ] {
        sqlx::query(
            r#"INSERT INTO "Alert" (
                   "_id", "version", "projectId", "title",
                   "currentAlertStateId", "alertSeverityId",
                   "alertNumber", "alertNumberWithPrefix",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj_a)
        .bind(title)
        .bind(sid)
        .bind(alert_sev_a)
        .bind(num)
        .bind(format!("#{num}"))
        .execute(&pool)
        .await?;
    }

    // IncidentEpisode (1 created, 1 resolved) & AlertEpisode (1 created).
    for (sid, title) in [(inc_created_a, "Inc Ep 1"), (inc_res_a, "Inc Ep Closed")] {
        sqlx::query(
            r#"INSERT INTO "IncidentEpisode" (
                   "_id", "version", "projectId", "title", "currentIncidentStateId",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj_a)
        .bind(title)
        .bind(sid)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" (
               "_id", "version", "projectId", "title", "currentAlertStateId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Alert Ep 1', $3, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_a)
    .bind(alert_created_a)
    .execute(&pool)
    .await?;

    // Pending invitation for owner_id in proj_a (and an accepted one that shouldn't count),
    // plus real Team + TeamMember + TeamPermission rows in proj_a and proj_b so multi-project
    // header counts hydrate owner_id's permissions across both projects (exact production path).
    let team_a = Uuid::new_v4();
    let team_b = Uuid::new_v4();
    for (tid, pid, name) in [(team_a, proj_a, "Core A"), (team_b, proj_b, "Core B")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(tid)
        .bind(pid)
        .bind(name)
        .bind(format!("team-{}", tid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" (
                   "_id", "version", "projectId", "teamId", "permission", "isBlockPermission",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, 'ProjectOwner', FALSE, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(tid)
        .execute(&pool)
        .await?;
    }
    for (pid, tid, accepted) in [
        (proj_a, team_a, false),
        (proj_a, team_a, true),
        (proj_b, team_b, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" (
                   "_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(tid)
        .bind(owner_id)
        .bind(accepted)
        .execute(&pool)
        .await?;
    }

    // Security cases (1 open, 1 closed) & 1 waiting playbook approval.
    let sec_open = Uuid::new_v4();
    let sec_closed = Uuid::new_v4();
    let sec_prio = Uuid::new_v4();
    for (sid, name, order, is_closed) in [
        (sec_open, "Open", 1, false),
        (sec_closed, "Closed", 2, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStatus" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "isClosedStatus", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(proj_a)
        .bind(name)
        .bind(format!("scs-{}", sid.simple()))
        .bind(order)
        .bind(is_closed)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'P1', $3, '#dc2626', 1, NOW(), NOW())"#,
    )
    .bind(sec_prio)
    .bind(proj_a)
    .bind(format!("scp-{}", sec_prio.simple()))
    .execute(&pool)
    .await?;

    let open_case_id = Uuid::new_v4();
    for (cid, sid, title) in [
        (open_case_id, sec_open, "Suspicious IAM key"),
        (Uuid::new_v4(), sec_closed, "Closed phishing"),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityCase" (
                   "_id", "version", "projectId", "title",
                   "securityCaseStatusId", "securityCasePriorityId",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
        )
        .bind(cid)
        .bind(proj_a)
        .bind(title)
        .bind(sid)
        .bind(sec_prio)
        .execute(&pool)
        .await?;
    }
    // A run waiting for approval, as Node stored it, and one that is done.
    for status in ["Waiting for Approval", "Succeeded"] {
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybookRun" (
                   "_id", "version", "projectId", "securityCaseId", "status",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj_a)
        .bind(open_case_id)
        .bind(status)
        .execute(&pool)
        .await?;
    }

    // DataStore (1 failed connected -> DO attention +1), DataSecurityIssue (1 open, 1 resolved),
    // DataAsset (1 late -> DO attention +1), DataPipeline (1 failed -> DO attention +1),
    // DataCheck (1 failing -> DO attention +1), DataProduct (1 late -> DO attention +1),
    // DataReconciliation (1 drifted -> DO attention +1) => total DO attention = 6.
    let store_failed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" (
               "_id", "version", "projectId", "name", "storeKey", "kind",
               "isArchived", "isTableHealthEnabled", "tableHealthStatus", "connectionString",
               "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, 'Snowflake Prod', 'sf-prod', 'Snowflake',
               FALSE, TRUE, 'Failed', 'snowflake://acct/prod', NOW(), NOW()
           )"#,
    )
    .bind(store_failed)
    .bind(proj_a)
    .execute(&pool)
    .await?;

    for (status, key) in [("Open", "issue-1"), ("Resolved", "issue-2")] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" (
                   "_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                   "title", "severity", "status", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, 'public-bucket', 'Public PII', 'High', $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj_a)
        .bind(store_failed)
        .bind(key)
        .bind(status)
        .execute(&pool)
        .await?;
    }

    let late_asset = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataAsset" (
               "_id", "version", "projectId", "dataStoreId", "assetKey", "name",
               "isDropped", "lateAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'orders_tbl', 'orders', FALSE, NOW() - interval '10 minutes', NOW(), NOW())"#,
    )
    .bind(late_asset)
    .bind(proj_a)
    .bind(store_failed)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataPipeline" (
               "_id", "version", "projectId", "jobNamespace", "jobName", "pipelineKey",
               "lastRunState", "lastRunStartedAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'etl', 'daily_orders', 'etl:daily_orders', 'FAIL', NOW(), NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_a)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataCheck" (
               "_id", "version", "projectId", "dataAssetId", "name", "checkType",
               "isEnabled", "health", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'orders_not_null', 'NullRate', TRUE, 'Failing', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_a)
    .bind(late_asset)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataProduct" (
               "_id", "version", "projectId", "name", "status", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Revenue Mart', 'Late', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_a)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataReconciliation" (
               "_id", "version", "projectId", "name", "toleranceType", "tolerance",
               "sourceMeasure", "targetMeasure", "status",
               "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, 'Stripe vs DW', 'Percent', 1.0,
               'RowCount', 'RowCount', 'Drifted', NOW(), NOW()
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_a)
    .execute(&pool)
    .await?;

    // TelemetryException: 2 unresolved, 1 resolved.
    for is_resolved in [false, false, true] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "version", "projectId", "primaryEntityId",
                   "isResolved", "isArchived", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, FALSE, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj_a)
        .bind(Uuid::new_v4())
        .bind(is_resolved)
        .execute(&pool)
        .await?;
    }

    insert_insights(&pool, proj_a).await?;

    // Authorize owner_id as ProjectOwner in BOTH proj_a and proj_b.
    let owner_str = owner_id.to_string();
    let proj_a_str = proj_a.to_string();
    let proj_b_str = proj_b.to_string();
    let _ = user_headers(&owner_str, &proj_b_str);
    let owner_hdrs = user_headers(&owner_str, &proj_a_str);

    // 1. All flags on -> exact 11 Node keys with real PG counts across projects.
    let resp = send_json(
        &router,
        Method::POST,
        "/api/dashboard/header-counts",
        &owner_hdrs,
        &json!({
            "includeSecurityEvents": true,
            "includeDataSecurity": true,
            "includeDataObservability": true,
            "includeExceptions": true,
            "includeAiInsights": true,
        }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK, "body: {:?}", resp.text());
    let body = resp.json()?;
    assert_eq!(body["incidentsCount"], 3);
    assert_eq!(body["alertsCount"], 1);
    assert_eq!(body["incidentEpisodesCount"], 1);
    assert_eq!(body["alertEpisodesCount"], 1);
    assert_eq!(body["invitationsCount"], 1);
    assert_eq!(body["securityCasesCount"], 1);
    assert_eq!(body["securityApprovalsCount"], 1);
    assert_eq!(body["dataSecurityIssuesCount"], 1);
    assert_eq!(body["dataObservabilityIssuesCount"], 6);
    assert_eq!(body["unresolvedExceptionsCount"], 2);
    // What asks for attention: neither what is only noted nor what has its fix on its way.
    assert_eq!(body["aiInsightsCount"], 1);

    // 2. Product flags omitted/false -> product-gated counts stay 0 while core counts stay live.
    let base_resp = send_json(
        &router,
        Method::POST,
        "/api/dashboard/header-counts",
        &owner_hdrs,
        &json!({}),
    )
    .await?;
    assert_eq!(base_resp.status, StatusCode::OK);
    let base_body = base_resp.json()?;
    assert_eq!(base_body["incidentsCount"], 3);
    assert_eq!(base_body["alertsCount"], 1);
    assert_eq!(base_body["securityCasesCount"], 0);
    assert_eq!(base_body["securityApprovalsCount"], 0);
    assert_eq!(base_body["dataSecurityIssuesCount"], 0);
    assert_eq!(base_body["dataObservabilityIssuesCount"], 0);
    assert_eq!(base_body["unresolvedExceptionsCount"], 0);
    assert_eq!(base_body["aiInsightsCount"], 0);

    // 3. Limited user with ONLY ReadProjectIncident in proj_a sees 2 incidents (no leakage from proj_b)
    //    and 0 for every unauthorized count without throwing 403.
    let limited_str = limited_id.to_string();
    let limited_hdrs = member_headers(&limited_str, &proj_a_str, "ReadProjectIncident");
    let lim_resp = send_json(
        &router,
        Method::POST,
        "/api/dashboard/header-counts",
        &limited_hdrs,
        &json!({
            "includeSecurityEvents": true,
            "includeDataSecurity": true,
            "includeDataObservability": true,
            "includeExceptions": true,
            "includeAiInsights": true,
        }),
    )
    .await?;
    assert_eq!(lim_resp.status, StatusCode::OK);
    let lim_body = lim_resp.json()?;
    assert_eq!(lim_body["incidentsCount"], 2);
    assert_eq!(lim_body["alertsCount"], 0);
    assert_eq!(lim_body["securityCasesCount"], 0);
    assert_eq!(lim_body["dataSecurityIssuesCount"], 0);
    assert_eq!(lim_body["unresolvedExceptionsCount"], 0);
    assert_eq!(lim_body["aiInsightsCount"], 0);

    Ok(())
}

#[tokio::test]
async fn home_overview_live_pg_full_columns_relations_signals_and_privacy() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let router = pg_router(pool.clone());

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let other_id = Uuid::new_v4();
    insert_project(&pool, project_id, "HomeCo").await?;
    insert_user(&pool, owner_id, "owner@home.test", "Owner").await?;
    insert_user(&pool, member_id, "member@home.test", "Member").await?;
    insert_user(&pool, other_id, "other@home.test", "Other").await?;
    insert_insights(&pool, project_id).await?;

    // Monitor statuses & monitors.
    let mon_op = Uuid::new_v4();
    let mon_down = Uuid::new_v4();
    for (sid, name, prio, is_op) in [
        (mon_op, "Operational", 1, true),
        (mon_down, "Offline", 2, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (
                   "_id", "version", "projectId", "name", "slug", "color", "priority",
                   "isOperationalState", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, '#22c55e', $5, $6, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("ms-{}", sid.simple()))
        .bind(prio)
        .bind(is_op)
        .execute(&pool)
        .await?;
    }
    let mon_api = Uuid::new_v4();
    let mon_web = Uuid::new_v4();
    for (mid, name, status_id) in [
        (mon_api, "Checkout API", mon_down),
        (mon_web, "Marketing Web", mon_op),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" (
                   "_id", "version", "projectId", "name", "slug", "monitorType",
                   "currentMonitorStatusId", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, 'API', $5, NOW(), NOW())"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(format!("mon-{}", mid.simple()))
        .bind(status_id)
        .execute(&pool)
        .await?;
    }

    // Incident states, severity, 1 public active owned by owner_id + 1 private active owned by other_id + 1 resolved.
    let inc_open = Uuid::new_v4();
    let inc_res = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    for (sid, name, order, is_c, is_r) in [
        (inc_open, "Investigating", 1, true, false),
        (inc_res, "Resolved", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isResolvedState", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, $7, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", sid.simple()))
        .bind(order)
        .bind(is_c)
        .bind(is_r)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Sev 1', $3, '#dc2626', 1, NOW(), NOW())"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("isev-{}", inc_sev.simple()))
    .execute(&pool)
    .await?;

    let inc_pub_id = Uuid::new_v4();
    let inc_priv_id = Uuid::new_v4();
    for (iid, state_id, title, num, is_priv) in [
        (inc_pub_id, inc_open, "Payments failing", 101, false),
        (inc_priv_id, inc_open, "Secret security incident", 102, true),
        (Uuid::new_v4(), inc_res, "Resolved old incident", 103, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId",
                   "incidentNumber", "incidentNumberWithPrefix", "isPrivate",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, NOW(), NOW())"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(title)
        .bind(format!("inc-{}", iid.simple()))
        .bind(state_id)
        .bind(inc_sev)
        .bind(num)
        .bind(format!("INC-{num}"))
        .bind(is_priv)
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_pub_id)
        .bind(mon_api)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_pub_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_priv_id)
    .bind(other_id)
    .execute(&pool)
    .await?;

    // Scheduled Maintenance: 1 Scheduled, 1 Ongoing, 1 Ended -> ONLY Ongoing should show up!
    let sm_sched = Uuid::new_v4();
    let sm_ongoing = Uuid::new_v4();
    let sm_ended = Uuid::new_v4();
    for (sid, name, order, is_s, is_o, is_e) in [
        (sm_sched, "Scheduled", 1, true, false, false),
        (sm_ongoing, "Ongoing", 2, false, true, false),
        (sm_ended, "Ended", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "isScheduledState", "isOngoingState", "isEndedState",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, '#3b82f6', $5, $6, $7, $8, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("sms-{}", sid.simple()))
        .bind(order)
        .bind(is_s)
        .bind(is_o)
        .bind(is_e)
        .execute(&pool)
        .await?;
    }
    for (sid, title) in [
        (sm_sched, "Future Upgrade"),
        (sm_ongoing, "Live DB Failover"),
        (sm_ended, "Completed Patch"),
    ] {
        let mid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" (
                   "_id", "version", "projectId", "title", "slug",
                   "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW() + interval '1 hour', NOW(), NOW())"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(title)
        .bind(format!("sm-{}", mid.simple()))
        .bind(sid)
        .execute(&pool)
        .await?;
    }

    // SLOs: 1 At Risk, 1 Budget Exhausted, 1 Healthy, 1 Archived At Risk -> 2 needing attention, 3 total.
    for (name, status, archived) in [
        ("Checkout SLO", "At Risk", false),
        ("Auth SLO", "Budget Exhausted", false),
        ("Docs SLO", "Healthy", false),
        ("Old SLO", "At Risk", true),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" (
                   "_id", "version", "projectId", "name", "slug", "targetPercentage",
                   "sloStatus", "isEnabled", "isArchived", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, 99.9, $5, TRUE, $6, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("slo-{}", id.simple()))
        .bind(status)
        .bind(archived)
        .execute(&pool)
        .await?;
    }

    // Open SecurityCase signal.
    let sec_open = Uuid::new_v4();
    let sec_prio = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isClosedStatus", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Investigating', $3, '#ef4444', 1, FALSE, NOW(), NOW())"#,
    )
    .bind(sec_open)
    .bind(project_id)
    .bind(format!("scs-{}", sec_open.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1, NOW(), NOW())"#,
    )
    .bind(sec_prio)
    .bind(project_id)
    .bind(format!("scp-{}", sec_prio.simple()))
    .execute(&pool)
    .await?;
    let leaked_token_case = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "title",
               "securityCaseStatusId", "securityCasePriorityId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Leaked Token', $3, $4, NOW(), NOW())"#,
    )
    .bind(leaked_token_case)
    .bind(project_id)
    .bind(sec_open)
    .bind(sec_prio)
    .execute(&pool)
    .await?;
    // A playbook run on it that waits for approval, as Node stored it, and one that is done.
    for (name, status) in [("Contain", "Waiting for Approval"), ("Triage", "Succeeded")] {
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybookRun" (
                   "_id", "version", "projectId", "securityCaseId", "playbookName", "status",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(leaked_token_case)
        .bind(name)
        .bind(status)
        .execute(&pool)
        .await?;
    }

    let owner_str = owner_id.to_string();
    let proj_str = project_id.to_string();
    let owner_hdrs = user_headers(&owner_str, &proj_str);

    // 1. Full Home Overview as ProjectOwner.
    let resp = send_json(
        &router,
        Method::POST,
        "/api/dashboard/home-overview",
        &owner_hdrs,
        &json!({
            "parts": [
                "activeIncidents",
                "activeAlerts",
                "notOperationalMonitors",
                "ongoingMaintenance",
                "slosNeedingAttention"
            ],
            "totals": ["totalMonitors", "totalSlos"],
            "signals": [
                "openSecurityCases",
                "pendingSecurityApprovals",
                "openDataSecurityIssues",
                "openDataObservabilityIssues",
                "unresolvedExceptions",
                "newAiInsights"
            ]
        }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK, "body: {:?}", resp.text());
    let body = resp.json()?;

    assert_eq!(body["activeIncidents"]["count"], 2);
    let inc_items = body["activeIncidents"]["items"]
        .as_array()
        .ok_or("activeIncidents.items array")?;
    let pub_inc = inc_items
        .iter()
        .find(|r| r["_id"] == inc_pub_id.to_string())
        .ok_or("expected public incident in activeIncidents")?;
    assert_eq!(pub_inc["title"], "Payments failing");
    assert_eq!(pub_inc["incidentNumber"], 101);
    assert_eq!(pub_inc["incidentNumberWithPrefix"], "INC-101");
    assert_eq!(pub_inc["currentIncidentState"]["name"], "Investigating");
    assert_eq!(pub_inc["incidentSeverity"]["name"], "Sev 1");
    let monitors = pub_inc["monitors"].as_array().ok_or("monitors relation")?;
    assert_eq!(monitors.len(), 1);
    assert_eq!(monitors[0]["name"], "Checkout API");
    // Each row says who owns it, a monitor nobody owns too.
    let owner_of = |part: &str, row: Uuid| body[part]["whose"][row.to_string()]["owners"].clone();
    let owners = owner_of("activeIncidents", inc_pub_id);
    assert_eq!(owners[0]["kind"], "user");
    assert_eq!(owners[0]["user"]["name"]["value"], "Owner");
    assert_eq!(owner_of("notOperationalMonitors", mon_api), json!([]));

    assert_eq!(body["notOperationalMonitors"]["count"], 1);
    assert_eq!(body["ongoingMaintenance"]["count"], 1);
    assert_eq!(
        body["ongoingMaintenance"]["items"][0]["title"],
        "Live DB Failover"
    );
    assert_eq!(body["slosNeedingAttention"]["count"], 2);
    assert_eq!(body["totalMonitors"], 2);
    assert_eq!(body["totalSlos"], 3);
    assert_eq!(body["openSecurityCases"]["count"], 1);
    assert_eq!(
        body["openSecurityCases"]["items"][0]["title"],
        "Leaked Token"
    );
    // The playbook step waiting for approval, counted and listed.
    assert_eq!(body["pendingSecurityApprovals"]["count"], 1);
    assert_eq!(
        body["pendingSecurityApprovals"]["items"][0]["playbookName"],
        "Contain"
    );
    // As many insights as the header counts.
    assert_eq!(body["newAiInsights"]["count"], 1);
    assert_eq!(
        body["newAiInsights"]["items"][0]["title"],
        "Latency jump: ActionRequired"
    );

    // 2. Owner filter (`owners` OwnedBy wire object): narrows to only incidents owned by owner_id.
    let owned_resp = send_json(
        &router,
        Method::POST,
        "/api/dashboard/home-overview",
        &owner_hdrs,
        &json!({
            "parts": ["activeIncidents"],
            "owners": {
                "_type": "OwnedBy",
                "match": "AnyOf",
                "userIds": [owner_str],
                "teamIds": []
            }
        }),
    )
    .await?;
    assert_eq!(owned_resp.status, StatusCode::OK);
    let owned_body = owned_resp.json()?;
    assert_eq!(owned_body["activeIncidents"]["count"], 1);
    assert_eq!(
        owned_body["activeIncidents"]["items"][0]["_id"],
        inc_pub_id.to_string()
    );

    // 3. Regular ProjectMember does NOT see private incident owned by other_id.
    let member_str = member_id.to_string();
    let member_hdrs = member_headers(&member_str, &proj_str, "ProjectMember");
    let mem_resp = send_json(
        &router,
        Method::POST,
        "/api/dashboard/home-overview",
        &member_hdrs,
        &json!({ "parts": ["activeIncidents"] }),
    )
    .await?;
    assert_eq!(mem_resp.status, StatusCode::OK);
    let mem_body = mem_resp.json()?;
    assert_eq!(mem_body["activeIncidents"]["count"], 1);
    assert_eq!(
        mem_body["activeIncidents"]["items"][0]["_id"],
        inc_pub_id.to_string()
    );
    // Nor whose it is.
    let told = mem_body["activeIncidents"]["whose"]
        .as_object()
        .ok_or("whose the rows are")?;
    assert_eq!(told.keys().collect::<Vec<_>>(), [&inc_pub_id.to_string()]);

    Ok(())
}

#[tokio::test]
async fn dashboard_header_counts_and_home_overview_propagate_db_errors_never_zero() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let router = pg_router(pool.clone());
    let project_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let hdrs = user_headers(&user_id, &project_id);

    // Close the pool to simulate a real database outage.
    pool.close().await;

    let hc = send_json(
        &router,
        Method::POST,
        "/api/dashboard/header-counts",
        &hdrs,
        &json!({}),
    )
    .await?;
    assert_eq!(
        hc.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "header-counts MUST propagate DB errors rather than silently returning 0: {:?}",
        hc.text()
    );

    let ho = send_json(
        &router,
        Method::POST,
        "/api/dashboard/home-overview",
        &hdrs,
        &json!({ "parts": ["activeIncidents"] }),
    )
    .await?;
    assert_eq!(
        ho.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "home-overview MUST propagate DB errors rather than silently returning 0: {:?}",
        ho.text()
    );

    // Verify response does not claim 0 incidents.
    let ho_val: Value = ho.json().unwrap_or(Value::Null);
    assert!(ho_val.get("activeIncidents").is_none());

    Ok(())
}

/// Regression test for `#14496`: a master admin's notification bell (`POST /api/dashboard/header-counts`)
/// and multi-tenant fallback queries (`is_multi_tenant_request: true`) must count ONLY unacknowledged
/// incidents/alerts/episodes in projects the master admin actually belongs to — never projects they
/// are not a member of — while still counting their own pending project invitations and keeping
/// Admin Dashboard (non-multi-tenant, tenantless) reads instance-wide.
#[tokio::test]
async fn master_admin_header_counts_and_multi_tenant_reads_scope_to_member_projects_only(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let config = PlatformConfig::default();
    let token_signing_key = config.token_signing_key.clone();
    let resolver = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(config.encryption_secret.clone()),
            previous_encryption_secret: config.previous_encryption_secret.clone(),
            billing_enabled: config.is_billing_enabled,
            ..Default::default()
        },
        token_signing_key.clone(),
    ));
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ));
    let router = build_api_router(state, PlatformAuth::new(resolver));

    let proj_a = Uuid::new_v4();
    let proj_b = Uuid::new_v4();
    insert_project(&pool, proj_a, "Member Project A").await?;
    insert_project(&pool, proj_b, "Other Project B").await?;

    // Seed two master admins: one is a member of Project A only (plus invited to Project B);
    // the second belongs to NO projects (plus invited to Project B).
    let admin_in_a = Uuid::new_v4();
    let admin_no_proj = Uuid::new_v4();
    for (uid, email, name) in [
        (admin_in_a, "admin-a@example.test", "Admin A"),
        (admin_no_proj, "admin-none@example.test", "Admin None"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin", "isBlocked", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, true, false, NOW(), NOW())"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("u-{}", uid.simple()))
        .execute(&pool)
        .await?;
    }

    let make_session_token = |uid: Uuid, email: &str| {
        let session_id = Uuid::new_v4();
        let tok = sign_session_token(
            &token_signing_key,
            &SessionTokenFields {
                user_id: uid.to_string(),
                email: email.to_string(),
                name: "Master Admin".to_string(),
                timezone: None,
                is_master_admin: true,
                is_global_login: true,
                session_id: session_id.to_string(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            chrono::Utc::now().timestamp() - 1,
            900,
        );
        (session_id, tok)
    };
    let (sess_a, tok_a) = make_session_token(admin_in_a, "admin-a@example.test");
    let (sess_none, tok_none) = make_session_token(admin_no_proj, "admin-none@example.test");
    for (sid, uid) in [(sess_a, admin_in_a), (sess_none, admin_no_proj)] {
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
               VALUES ($1, 1, $2, $3, NOW() + interval '1 day', false)"#,
        )
        .bind(sid)
        .bind(uid)
        .bind(sid.to_string())
        .execute(&pool)
        .await?;
    }

    // Teams + memberships: admin_in_a accepted in Project A only; both have a pending invite in Project B.
    let team_a = Uuid::new_v4();
    let team_b = Uuid::new_v4();
    for (tid, pid, name) in [(team_a, proj_a, "Owners A"), (team_b, proj_b, "Owners B")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(tid)
        .bind(pid)
        .bind(name)
        .bind(format!("t-{}", tid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'ProjectOwner', false, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(tid)
        .execute(&pool)
        .await?;
    }
    for (pid, tid, uid, accepted) in [
        (proj_a, team_a, admin_in_a, true),
        (proj_b, team_b, admin_in_a, false),
        (proj_b, team_b, admin_no_proj, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(tid)
        .bind(uid)
        .bind(accepted)
        .execute(&pool)
        .await?;
    }

    // Seed IncidentStates / AlertStates / severities in BOTH projects.
    let inc_created_a = Uuid::new_v4();
    let inc_created_b = Uuid::new_v4();
    let inc_sev_a = Uuid::new_v4();
    let inc_sev_b = Uuid::new_v4();
    let alert_created_a = Uuid::new_v4();
    let alert_created_b = Uuid::new_v4();
    let alert_sev_a = Uuid::new_v4();
    let alert_sev_b = Uuid::new_v4();
    for (sid, pid) in [(inc_created_a, proj_a), (inc_created_b, proj_b)] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Created', $3, '#ef4444', 1, true, false, false, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(pid)
        .bind(format!("is-{}", sid.simple()))
        .execute(&pool)
        .await?;
    }
    for (sev, pid) in [(inc_sev_a, proj_a), (inc_sev_b, proj_b)] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1, NOW(), NOW())"#,
        )
        .bind(sev)
        .bind(pid)
        .bind(format!("isev-{}", sev.simple()))
        .execute(&pool)
        .await?;
    }
    for (sid, pid) in [(alert_created_a, proj_a), (alert_created_b, proj_b)] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isResolvedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Triggered', '#f59e0b', 1, true, false, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(pid)
        .execute(&pool)
        .await?;
    }
    for (sev, pid) in [(alert_sev_a, proj_a), (alert_sev_b, proj_b)] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'High', $3, '#f97316', 1, NOW(), NOW())"#,
        )
        .bind(sev)
        .bind(pid)
        .bind(format!("asev-{}", sev.simple()))
        .execute(&pool)
        .await?;
    }

    // Project A: 1 unacknowledged incident, 1 unacknowledged alert.
    // Project B: 2 unacknowledged incidents, 1 unacknowledged alert, 1 incident episode, 1 alert episode.
    for (pid, st, sev, title, num) in [
        (proj_a, inc_created_a, inc_sev_a, "A outage", 1),
        (proj_b, inc_created_b, inc_sev_b, "B outage 1", 1),
        (proj_b, inc_created_b, inc_sev_b, "B outage 2", 2),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                   "incidentNumberWithPrefix", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(pid)
        .bind(title)
        .bind(format!("inc-{}", id.simple()))
        .bind(st)
        .bind(sev)
        .bind(num)
        .bind(format!("#{num}"))
        .execute(&pool)
        .await?;
    }
    for (pid, st, sev, title) in [
        (proj_a, alert_created_a, alert_sev_a, "A alert"),
        (proj_b, alert_created_b, alert_sev_b, "B alert"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
                   "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 1, '#1', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(title)
        .bind(st)
        .bind(sev)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'B Inc Ep', $3, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_b)
    .bind(inc_created_b)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'B Alert Ep', $3, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_b)
    .bind(alert_created_b)
    .execute(&pool)
    .await?;

    // 1. Master admin in Project A only: bell counts ONLY Project A (never Project B), even when
    //    sending no tenantid or sending Project B's tenantid, while still counting pending invites.
    let auth_a = format!("Bearer {tok_a}");
    let proj_a_str = proj_a.to_string();
    let proj_b_str = proj_b.to_string();
    for hdrs in [
        vec![
            ("authorization", auth_a.as_str()),
            ("tenantid", proj_a_str.as_str()),
        ],
        vec![
            ("authorization", auth_a.as_str()),
            ("tenantid", proj_b_str.as_str()),
        ],
        vec![("authorization", auth_a.as_str())],
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            "/api/dashboard/header-counts",
            &hdrs,
            &json!({}),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "body: {:?}", resp.text());
        let body = resp.json()?;
        assert_eq!(
            body["incidentsCount"], 1,
            "must count only Project A: {body}"
        );
        assert_eq!(body["alertsCount"], 1, "must count only Project A: {body}");
        assert_eq!(
            body["incidentEpisodesCount"], 0,
            "must exclude Project B: {body}"
        );
        assert_eq!(
            body["alertEpisodesCount"], 0,
            "must exclude Project B: {body}"
        );
        assert_eq!(
            body["invitationsCount"], 1,
            "pending invite in Project B must still be counted: {body}"
        );
    }

    // 2. Master admin belonging to NO projects: bell hits zero-member fallback path and counts 0
    //    incidents/alerts/episodes (never instance-wide 3/2/1/1), while still counting their invite.
    let auth_none = format!("Bearer {tok_none}");
    let none_resp = send_json(
        &router,
        Method::POST,
        "/api/dashboard/header-counts",
        &[("authorization", auth_none.as_str())],
        &json!({}),
    )
    .await?;
    assert_eq!(
        none_resp.status,
        StatusCode::OK,
        "body: {:?}",
        none_resp.text()
    );
    let none_body = none_resp.json()?;
    assert_eq!(none_body["incidentsCount"], 0, "{none_body}");
    assert_eq!(none_body["alertsCount"], 0, "{none_body}");
    assert_eq!(none_body["incidentEpisodesCount"], 0, "{none_body}");
    assert_eq!(none_body["alertEpisodesCount"], 0, "{none_body}");
    assert_eq!(none_body["invitationsCount"], 1, "{none_body}");

    // 3. Direct multi-tenant relation-filter fallback query (Header.tsx client fallback & server
    //    fallback: `{ currentIncidentState: { isCreatedState: true } }` with is_multi_tenant_request)
    //    counts ONLY member projects; Admin Dashboard non-multi-tenant tenantless read still sees all 3.
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let inc_table = find_table("Incident").ok_or("Incident table")?;
    let rel_query = json!({ "currentIncidentState": { "isCreatedState": true } })
        .as_object()
        .cloned()
        .ok_or("query obj")?;

    let mut mt_a = InteractionProps::master_admin(Some(admin_in_a.to_string()));
    mt_a.is_multi_tenant_request = true;
    mt_a.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![proj_a_str.clone()],
        global_permissions: Vec::new(),
    });
    assert_eq!(
        svc.count_by(inc_table, rel_query.clone(), None, &mt_a, false)
            .await?
            .count,
        1
    );

    let mut mt_none = InteractionProps::master_admin(Some(admin_no_proj.to_string()));
    mt_none.is_multi_tenant_request = true;
    mt_none.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: Vec::new(),
    });
    assert_eq!(
        svc.count_by(inc_table, rel_query.clone(), None, &mt_none, false)
            .await?
            .count,
        0
    );

    let admin_dashboard_props = InteractionProps::master_admin(Some(admin_no_proj.to_string()));
    assert_eq!(
        svc.count_by(inc_table, rel_query, None, &admin_dashboard_props, false)
            .await?
            .count,
        3
    );

    Ok(())
}

/// Multi-tenant header counts hydrate each project's billing plan when billing is enabled:
/// paid projects are counted, while unpaid projects and projects without a known plan fail
/// closed and are excluded. With billing disabled (self-hosted), planless projects count too.
#[tokio::test]
async fn header_counts_billing_enabled_counts_paid_and_excludes_unpaid_or_unknown_plan_projects(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let proj_paid = Uuid::new_v4();
    let proj_unpaid = Uuid::new_v4();
    let proj_unknown = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    insert_user(&pool, user_id, "billing-user@example.test", "Billing User").await?;

    for (pid, name, plan_id, sub_status) in [
        (
            proj_paid,
            "Paid Co",
            Some(ENTERPRISE_MONTHLY_PLAN_ID),
            Some("active"),
        ),
        (
            proj_unpaid,
            "Unpaid Co",
            Some(ENTERPRISE_MONTHLY_PLAN_ID),
            Some("unpaid"),
        ),
        (proj_unknown, "No Plan Co", None, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "version", "name", "slug",
                   "paymentProviderPlanId", "paymentProviderSubscriptionStatus",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(name)
        .bind(format!("bp-{}", pid.simple()))
        .bind(plan_id)
        .bind(sub_status)
        .execute(&pool)
        .await?;

        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Owners', $3, NOW(), NOW())"#,
        )
        .bind(team_id)
        .bind(pid)
        .bind(format!("bt-{}", team_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'ProjectOwner', FALSE, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(team_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        let state_id = Uuid::new_v4();
        let sev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, 'Created', $3, '#ef4444', 1, TRUE, FALSE, FALSE, NOW(), NOW())"#,
        )
        .bind(state_id)
        .bind(pid)
        .bind(format!("bis-{}", state_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1, NOW(), NOW())"#,
        )
        .bind(sev_id)
        .bind(pid)
        .bind(format!("bisev-{}", sev_id.simple()))
        .execute(&pool)
        .await?;

        for num in [1, 2] {
            let inc_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Incident" (
                       "_id", "version", "projectId", "title", "slug",
                       "currentIncidentStateId", "incidentSeverityId",
                       "incidentNumber", "incidentNumberWithPrefix",
                       "createdAt", "updatedAt"
                   ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, NOW(), NOW())"#,
            )
            .bind(inc_id)
            .bind(pid)
            .bind(format!("{name} inc {num}"))
            .bind(format!("binc-{}", inc_id.simple()))
            .bind(state_id)
            .bind(sev_id)
            .bind(num)
            .bind(format!("#{num}"))
            .execute(&pool)
            .await?;
        }

        sqlx::query(
            r#"INSERT INTO "DataProduct" (
                   "_id", "version", "projectId", "name", "status", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, 'Revenue Mart', 'Late', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .execute(&pool)
        .await?;
    }

    let make_router_and_token = |billing_enabled: bool| -> TestResult<(axum::Router, String)> {
        let config = PlatformConfig {
            is_billing_enabled: billing_enabled,
            subscription_plans: test_subscription_plans(),
            ..PlatformConfig::default()
        };
        let signing_key = config.token_signing_key.clone();
        let resolver = Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            PgAuthSettings {
                encryption_secret: Some(config.encryption_secret.clone()),
                previous_encryption_secret: config.previous_encryption_secret.clone(),
                billing_enabled: config.is_billing_enabled,
                subscription_plans: config.subscription_plans.clone(),
                enterprise_edition: config.is_enterprise_edition,
                ..Default::default()
            },
            signing_key.clone(),
        ));
        let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
        let state = Arc::new(
            PlatformDomainState::with_components(
                config,
                Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
                Arc::new(InMemoryDataSourceExecutor::default()),
                Arc::new(InMemoryOAuthProvider),
            )
            .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>),
        );
        let router = build_api_router(state, PlatformAuth::new(resolver));
        Ok((router, signing_key))
    };

    let (billed_router, signing_key) = make_router_and_token(true)?;
    let session_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
           VALUES ($1, 1, $2, $3, NOW() + interval '1 day', FALSE)"#,
    )
    .bind(session_id)
    .bind(user_id)
    .bind(session_id.to_string())
    .execute(&pool)
    .await?;
    let tok = sign_session_token(
        &signing_key,
        &SessionTokenFields {
            user_id: user_id.to_string(),
            email: "billing-user@example.test".to_string(),
            name: "Billing User".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: session_id.to_string(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        chrono::Utc::now().timestamp() - 1,
        900,
    );
    let auth = format!("Bearer {tok}");
    let paid_str = proj_paid.to_string();

    // Billing enabled: only the 2 incidents in proj_paid are counted; unpaid and planless are excluded.
    let billed_resp = send_json(
        &billed_router,
        Method::POST,
        "/api/dashboard/header-counts",
        &[
            ("authorization", auth.as_str()),
            ("tenantid", paid_str.as_str()),
        ],
        &json!({}),
    )
    .await?;
    assert_eq!(
        billed_resp.status,
        StatusCode::OK,
        "body: {:?}",
        billed_resp.text()
    );
    let billed_body = billed_resp.json()?;
    assert_eq!(billed_body["incidentsCount"], 2, "{billed_body}");

    // The number of Data Observability is of what its pages show: those of an unpaid project are
    // closed.
    for (project, count) in [(proj_paid, 1), (proj_unpaid, 0)] {
        let project = project.to_string();
        let resp = send_json(
            &billed_router,
            Method::POST,
            "/api/dashboard/header-counts",
            &[
                ("authorization", auth.as_str()),
                ("tenantid", project.as_str()),
            ],
            &json!({ "includeDataObservability": true }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "body: {:?}", resp.text());
        assert_eq!(resp.json()?["dataObservabilityIssuesCount"], count);
    }

    // Also works without a tenantid header (all projects hydrated via resolver).
    let tenantless_resp = send_json(
        &billed_router,
        Method::POST,
        "/api/dashboard/header-counts",
        &[("authorization", auth.as_str())],
        &json!({}),
    )
    .await?;
    assert_eq!(tenantless_resp.status, StatusCode::OK);
    assert_eq!(tenantless_resp.json()?["incidentsCount"], 2);

    // Billing disabled (self-hosted): all 6 incidents across all 3 projects are counted.
    let (unbilled_router, _) = make_router_and_token(false)?;
    let unbilled_resp = send_json(
        &unbilled_router,
        Method::POST,
        "/api/dashboard/header-counts",
        &[
            ("authorization", auth.as_str()),
            ("tenantid", paid_str.as_str()),
        ],
        &json!({}),
    )
    .await?;
    assert_eq!(unbilled_resp.status, StatusCode::OK);
    assert_eq!(unbilled_resp.json()?["incidentsCount"], 6);

    Ok(())
}
