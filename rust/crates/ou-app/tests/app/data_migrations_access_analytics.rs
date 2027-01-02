//! Real PostgreSQL + ClickHouse behavioral tests for all 11 access/billing pre-`17.0.0`
//! migrations (`pre17_access_billing.rs`) and all 7 analytics/platform pre-`17.0.0`
//! migrations (`pre17_analytics_platform.rs`).

use chrono::{Duration, Utc};
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_app::datastores::Datastores;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::support::{allow_table_op, logged, refuse_table_op, Services, TestResult, LIMIT};

const SECRET: &str = "test-access-analytics-migration-secret";

async fn seed_project(pool: &sqlx::PgPool, name: &str, plan_id: Option<&str>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("p-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(name)
    .bind(slug)
    .bind(plan_id)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_user(pool: &sqlx::PgPool, email: &str, tz: Option<&str>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("u-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "timezone")
           VALUES ($1, 1, $2, $3, true, $4)"#,
    )
    .bind(id)
    .bind(email)
    .bind(slug)
    .bind(tz)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_team(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    name: &str,
    is_editable: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("t-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "isPermissionsEditable")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(slug)
    .bind(is_editable)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_label(pool: &sqlx::PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("l-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, $3, $4, '#3b82f6')"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn pre17_access_billing_migrations_transform_permissions_invitations_and_requests(
) -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env_no_billing = services.env(&[("BILLING_ENABLED", "false")]);
    let ds = Datastores::connect(&env_no_billing, LIMIT).await?;
    let pool = &ds.postgres;

    let runner_no_billing = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(ds.clickhouse.clone()),
        ds.cache.clone(),
        &env_no_billing,
        SECRET.to_string(),
        None,
    );

    // Billing-disabled no-ops
    runner_no_billing
        .run_domain_migration("MigrateToMeteredSubscription")
        .await?;
    runner_no_billing
        .run_domain_migration("UpdateActiveMonitorCountToBillingProvider")
        .await?;
    runner_no_billing
        .run_domain_migration("NotifyOwnersOfStoppedApiKeysAndScim")
        .await?;

    // Seed Project, Users, Teams, Labels, API Keys
    let proj_free = seed_project(pool, "Free <Proj>", Some("price_free_m")).await?;
    let proj_growth = seed_project(pool, "Growth Proj", Some("price_growth_m")).await?;
    let proj_scale = seed_project(pool, "Scale Proj", Some("price_scale_m")).await?;

    let owner_user = seed_user(pool, "owner@example.com", Some("America/New_York")).await?;
    let blocked_user = seed_user(pool, "blocked@example.com", None).await?;
    let pending_only_user = seed_user(pool, "pending@example.com", None).await?;

    let label_a = seed_label(pool, proj_free, "prod-2").await?;
    let label_b = seed_label(pool, proj_free, "prod-10").await?;

    // Teams: editable, non-editable, owner allow, owner block
    let team_edit = seed_team(pool, proj_free, "Editable Team", true).await?;
    let team_locked = seed_team(pool, proj_free, "Locked Team", false).await?;
    let team_user_only = seed_team(pool, proj_free, "User Only Team", true).await?;
    let team_owner = seed_team(pool, proj_free, "Owners", true).await?;
    let team_block_owner = seed_team(pool, proj_free, "Blocked Owners", true).await?;
    let team_growth_owner = seed_team(pool, proj_growth, "Growth Owners", true).await?;

    // TeamMembers:
    // - owner_user accepted in team_edit AND team_owner, plus PENDING in team_locked (should auto-accept!)
    // - blocked_user accepted in team_owner AND team_block_owner (should be excluded from project owners!)
    // - pending_only_user ONLY pending in team_edit (must stay pending!)
    for (uid, pid, tid, accepted) in [
        (owner_user, proj_free, team_edit, true),
        (owner_user, proj_free, team_owner, true),
        (owner_user, proj_free, team_locked, false),
        (blocked_user, proj_free, team_owner, true),
        (blocked_user, proj_free, team_block_owner, true),
        (pending_only_user, proj_free, team_edit, false),
        (owner_user, proj_growth, team_growth_owner, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(tid)
        .bind(uid)
        .bind(accepted)
        .execute(pool)
        .await?;
    }

    // Seed cached project permissions entry to verify cache drop runs
    let perm_cache_key = format!("project-permissions-{owner_user}:{proj_free}");
    ds.cache_backend()
        .set(
            &perm_cache_key,
            "cached".to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;

    // 1. MigrateDefaultUserNotificationRule
    let inc_sev = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'crit', '#ef4444', 1)"#,
    )
    .bind(inc_sev)
    .bind(proj_free)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'acrit', '#ef4444', 1)"#,
    )
    .bind(alert_sev)
    .bind(proj_free)
    .execute(pool)
    .await?;

    runner_no_billing
        .run_domain_migration("MigrateDefaultUserNotificationRule")
        .await?;
    let email_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "UserEmail"
           WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = true"#,
    )
    .bind(proj_free)
    .bind(owner_user)
    .fetch_one(pool)
    .await?;
    assert_eq!(email_count, 1);
    // Second run takes the `existing_email = Some(id)` branch idempotently
    runner_no_billing
        .run_domain_migration("MigrateDefaultUserNotificationRule")
        .await?;

    // 2. AcceptPendingTeamInvitationsOfProjectMembers
    runner_no_billing
        .run_domain_migration("AcceptPendingTeamInvitationsOfProjectMembers")
        .await?;
    let owner_locked_accepted: bool = sqlx::query_scalar(
        r#"SELECT "hasAcceptedInvitation" FROM "TeamMember"
           WHERE "userId" = $1 AND "teamId" = $2"#,
    )
    .bind(owner_user)
    .bind(team_locked)
    .fetch_one(pool)
    .await?;
    assert!(owner_locked_accepted);
    let pending_still_pending: bool = sqlx::query_scalar(
        r#"SELECT "hasAcceptedInvitation" FROM "TeamMember"
           WHERE "userId" = $1 AND "teamId" = $2"#,
    )
    .bind(pending_only_user)
    .bind(team_edit)
    .fetch_one(pool)
    .await?;
    assert!(!pending_still_pending);
    assert_eq!(ds.cache_backend().get(&perm_cache_key).await?, None);

    // 3. AddScheduledMaintenanceTemplateOwnerPermissions
    // - team_edit has BOTH CreateScheduledMaintenanceOwnerTeam + CreateScheduledMaintenanceOwnerUser (with label_a) -> both copied!
    // - team_user_only has ONLY CreateScheduledMaintenanceOwnerUser (allow) -> must NOT widen access!
    // - team_locked has both, non-editable -> skipped!
    let tp_team = Uuid::new_v4();
    let tp_user = Uuid::new_v4();
    let tp_locked = Uuid::new_v4();
    let tp_user_only = Uuid::new_v4();
    for (id, tid, perm, is_block) in [
        (
            tp_team,
            team_edit,
            "CreateScheduledMaintenanceOwnerTeam",
            false,
        ),
        (
            tp_user,
            team_edit,
            "CreateScheduledMaintenanceOwnerUser",
            false,
        ),
        (
            tp_locked,
            team_locked,
            "CreateScheduledMaintenanceOwnerTeam",
            false,
        ),
        (
            tp_user_only,
            team_user_only,
            "CreateScheduledMaintenanceOwnerUser",
            false,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamPermission"
               ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
               VALUES ($1, 1, $2, $3, $4, $5, 'All')"#,
        )
        .bind(id)
        .bind(proj_free)
        .bind(tid)
        .bind(perm)
        .bind(is_block)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(tp_team)
    .bind(label_a)
    .execute(pool)
    .await?;

    // ApiKey permissions too
    let api_key_1 = Uuid::new_v4();
    let api_key_2 = Uuid::new_v4();
    let future_exp = Utc::now() + Duration::days(30);
    for (kid, name, slug) in [(api_key_1, "Key 1", "key-1"), (api_key_2, "Key 2", "key-2")] {
        sqlx::query(
            r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey", "expiresAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(kid)
        .bind(proj_free)
        .bind(name)
        .bind(slug)
        .bind(Uuid::new_v4())
        .bind(future_exp)
        .execute(pool)
        .await?;
    }
    let akp_team = Uuid::new_v4();
    let akp_user = Uuid::new_v4();
    let akp_user_only = Uuid::new_v4();
    for (id, kid, perm) in [
        (akp_team, api_key_1, "CreateScheduledMaintenanceOwnerTeam"),
        (akp_user, api_key_1, "CreateScheduledMaintenanceOwnerUser"),
        (
            akp_user_only,
            api_key_2,
            "CreateScheduledMaintenanceOwnerUser",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "ApiKeyPermission"
               ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
               VALUES ($1, 1, $2, $3, $4, false)"#,
        )
        .bind(id)
        .bind(proj_free)
        .bind(kid)
        .bind(perm)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(akp_team)
    .bind(label_a)
    .execute(pool)
    .await?;

    runner_no_billing
        .run_domain_migration("AddScheduledMaintenanceTemplateOwnerPermissions")
        .await?;
    let copied_team_perms: Vec<String> = sqlx::query_scalar(
        r#"SELECT "permission" FROM "TeamPermission"
           WHERE "teamId" = $1 AND "permission" LIKE 'CreateScheduledMaintenanceTemplateOwner%'
           ORDER BY "permission""#,
    )
    .bind(team_edit)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        copied_team_perms,
        vec![
            "CreateScheduledMaintenanceTemplateOwnerTeam",
            "CreateScheduledMaintenanceTemplateOwnerUser"
        ]
    );
    let user_only_copied: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "TeamPermission"
           WHERE "teamId" = $1 AND "permission" = 'CreateScheduledMaintenanceTemplateOwnerUser'"#,
    )
    .bind(team_user_only)
    .fetch_one(pool)
    .await?;
    assert_eq!(user_only_copied, 0, "must not widen access");

    let copied_key_perms: Vec<String> = sqlx::query_scalar(
        r#"SELECT "permission" FROM "ApiKeyPermission"
           WHERE "apiKeyId" = $1 AND "permission" LIKE 'CreateScheduledMaintenanceTemplateOwner%'
           ORDER BY "permission""#,
    )
    .bind(api_key_1)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        copied_key_perms,
        vec![
            "CreateScheduledMaintenanceTemplateOwnerTeam",
            "CreateScheduledMaintenanceTemplateOwnerUser"
        ]
    );
    // Idempotent second run (hits `exists == true` branches)
    runner_no_billing
        .run_domain_migration("AddScheduledMaintenanceTemplateOwnerPermissions")
        .await?;

    // 4. AddTelemetryServiceMetricsPermissions (copies, updates, labels, non-editable, API keys)
    let tp_trace_copy = Uuid::new_v4();
    let tp_trace_upd = Uuid::new_v4();
    let tp_metric_existing = Uuid::new_v4();
    let tp_trace_locked = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamPermission"
           ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
           VALUES
             ($1, 1, $2, $3, 'ReadTelemetryServiceTraces', false, 'All'),
             ($4, 1, $2, $5, 'ReadTelemetryServiceTraces', false, 'All'),
             ($6, 1, $2, $5, 'ReadTelemetryServiceMetrics', false, 'Owned'),
             ($7, 1, $2, $8, 'ReadTelemetryServiceTraces', false, 'All')"#,
    )
    .bind(tp_trace_copy)
    .bind(proj_free)
    .bind(team_edit)
    .bind(tp_trace_upd)
    .bind(team_user_only)
    .bind(tp_metric_existing)
    .bind(tp_trace_locked)
    .bind(team_locked)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
           VALUES ($1, $2), ($3, $4)"#,
    )
    .bind(tp_trace_copy)
    .bind(label_a)
    .bind(tp_trace_upd)
    .bind(label_b)
    .execute(pool)
    .await?;

    let akp_trace_copy = Uuid::new_v4();
    let akp_trace_upd = Uuid::new_v4();
    let akp_metric_existing = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission"
           ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
           VALUES
             ($1, 1, $2, $3, 'ReadTelemetryServiceTraces', false),
             ($4, 1, $2, $5, 'ReadTelemetryServiceTraces', false),
             ($6, 1, $2, $5, 'ReadTelemetryServiceMetrics', false)"#,
    )
    .bind(akp_trace_copy)
    .bind(proj_free)
    .bind(api_key_1)
    .bind(akp_trace_upd)
    .bind(api_key_2)
    .bind(akp_metric_existing)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
           VALUES ($1, $2), ($3, $4)"#,
    )
    .bind(akp_trace_copy)
    .bind(label_a)
    .bind(akp_trace_upd)
    .bind(label_b)
    .execute(pool)
    .await?;

    runner_no_billing
        .run_domain_migration("AddTelemetryServiceMetricsPermissions")
        .await?;

    let updated_scope: Option<String> =
        sqlx::query_scalar(r#"SELECT "scope" FROM "TeamPermission" WHERE "_id" = $1"#)
            .bind(tp_metric_existing)
            .fetch_one(pool)
            .await?;
    assert_eq!(updated_scope.as_deref(), Some("All"));
    let updated_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "TeamPermissionLabel" WHERE "teamPermissionId" = $1"#,
    )
    .bind(tp_metric_existing)
    .fetch_all(pool)
    .await?;
    assert_eq!(updated_labels, vec![label_b]);

    let key_metric_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "ApiKeyPermission"
           WHERE "apiKeyId" = $1 AND "permission" = 'ReadTelemetryServiceMetrics'"#,
    )
    .bind(api_key_1)
    .fetch_one(pool)
    .await?;
    assert_eq!(key_metric_count, 1);

    // 5. GenerateNewCertsForStatusPage
    let sp_id = Uuid::new_v4();
    let dom_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'SP', 'sp-1')"#,
    )
    .bind(sp_id)
    .bind(proj_free)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "domainVerificationText")
           VALUES ($1, 1, $2, 'example.test', 'example-test', 'verify-123')"#,
    )
    .bind(dom_id)
    .bind(proj_free)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain"
           ("_id", "version", "projectId", "statusPageId", "domainId", "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified", "isCustomCertificate")
           VALUES ($1, 1, $2, $3, $4, 'status', 'status.example.test', 'tok', false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_free)
    .bind(sp_id)
    .bind(dom_id)
    .execute(pool)
    .await?;
    runner_no_billing
        .run_domain_migration("GenerateNewCertsForStatusPage")
        .await?;

    // 6. RefreshOnCallSchedulesToAddCurrentUserOnRoster
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Primary Rotation', 'primary-rot')"#,
    )
    .bind(sched_id)
    .bind(proj_free)
    .execute(pool)
    .await?;
    runner_no_billing
        .run_domain_migration("RefreshOnCallSchedulesToAddCurrentUserOnRoster")
        .await?;

    // 7. RedactLatestIncomingRequests & MaskWebhookAddressesInLogs
    let ms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Up', 'up-ms', '#22c55e', 1)"#,
    )
    .bind(ms_id)
    .bind(proj_free)
    .execute(pool)
    .await?;
    let mon_redact = Uuid::new_v4();
    let mon_keep = Uuid::new_v4();
    let incoming_req = json!({
        "requestHeaders": { "Authorization": "Bearer super-secret-token", "X-Ok": "hello" },
        "requestBody": { "password": "hunter2", "status": "ok" },
        "incomingRequestReceivedAt": "2026-01-01T00:00:00Z"
    });
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
            "incomingMonitorRequest", "keepResponseContent")
           VALUES
             ($1, 1, $2, 'Incoming Redact', 'inc-red', 'Incoming Request', $3, $4::jsonb, false),
             ($5, 1, $2, 'Incoming Keep', 'inc-keep', 'Incoming Request', $3, $4::jsonb, true)"#,
    )
    .bind(mon_redact)
    .bind(proj_free)
    .bind(ms_id)
    .bind(&incoming_req)
    .bind(mon_keep)
    .execute(pool)
    .await?;

    runner_no_billing
        .run_domain_migration("RedactLatestIncomingRequests")
        .await?;
    let without_content = json!({
        "incomingRequestReceivedAt": "2026-01-01T00:00:00Z",
        "isResponseContentOmitted": true
    });
    let with_content = json!({
        "requestHeaders": { "Authorization": "[REDACTED]", "X-Ok": "hello" },
        "requestBody": { "password": "[REDACTED]", "status": "ok" },
        "incomingRequestReceivedAt": "2026-01-01T00:00:00Z"
    });
    for (monitor, seen) in [(mon_redact, without_content), (mon_keep, with_content)] {
        let kept: (Value, Value) = sqlx::query_as(
            r#"SELECT "incomingMonitorRequest", "incomingMonitorRequestAsReceived"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(pool)
        .await?;
        assert_eq!(kept, (seen, incoming_req.clone()));
    }

    runner_no_billing
        .run_domain_migration("MaskWebhookAddressesInLogs")
        .await?;

    // 8. Billing-enabled migrations: MigrateToMeteredSubscription, UpdateActiveMonitorCountToBillingProvider,
    //    NotifyOwnersOfStoppedApiKeysAndScim (Free project with API key + ProjectSCIM, Growth project with StatusPageSCIM, Scale project skipped!)
    sqlx::query(
        r#"INSERT INTO "TeamPermission"
           ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES
             ($1, 1, $2, $3, 'ProjectOwner', false),
             ($4, 1, $2, $5, 'ProjectOwner', true),
             ($6, 1, $7, $8, 'ProjectOwner', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_free)
    .bind(team_owner)
    .bind(Uuid::new_v4())
    .bind(team_block_owner)
    .bind(Uuid::new_v4())
    .bind(proj_growth)
    .bind(team_growth_owner)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken")
           VALUES ($1, 1, $2, 'Free SCIM', 'tok-1'), ($3, 1, $4, 'Scale SCIM', 'tok-2')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_free)
    .bind(Uuid::new_v4())
    .bind(proj_scale)
    .execute(pool)
    .await?;
    let sp_growth = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Growth SP', 'growth-sp')"#,
    )
    .bind(sp_growth)
    .bind(proj_growth)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSCIM" ("_id", "version", "projectId", "statusPageId", "name", "bearerToken")
           VALUES ($1, 1, $2, $3, 'Growth SP SCIM', 'tok-3')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_growth)
    .bind(sp_growth)
    .execute(pool)
    .await?;

    let env_billing = services.env(&[
        ("BILLING_ENABLED", "true"),
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,1,0,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,2,20,200",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_m,price_scale_y,3,50,500",
        ),
        (
            "SUBSCRIPTION_PLAN_ENTERPRISE",
            "Enterprise,price_ent_m,price_ent_y,4,100,1000",
        ),
    ]);
    let runner_billing = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(ds.clickhouse.clone()),
        ds.cache.clone(),
        &env_billing,
        SECRET.to_string(),
        None,
    );
    runner_billing
        .run_domain_migration("MigrateToMeteredSubscription")
        .await?;
    runner_billing
        .run_domain_migration("UpdateActiveMonitorCountToBillingProvider")
        .await?;
    runner_billing
        .run_domain_migration("NotifyOwnersOfStoppedApiKeysAndScim")
        .await?;
    // Since no SMTP is configured, mail delivery fails and planCutoffNoticeSentAt is released back to NULL.
    let notice_sent: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "planCutoffNoticeSentAt" FROM "Project" WHERE "_id" = $1"#)
            .bind(proj_free)
            .fetch_one(pool)
            .await?;
    assert_eq!(notice_sent, None);

    Ok(())
}

#[tokio::test]
async fn pre17_analytics_and_platform_migrations_backfill_postgres_and_clickhouse() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let ds = Datastores::connect(&env, LIMIT).await?;
    let pool = &ds.postgres;

    // 1. BackfillProductAnalyticsFromKeptSessions without ClickHouse must return Err
    let runner_no_ch =
        AppDomainDataMigrationRunner::new(pool.clone(), None, None, &env, SECRET.to_string(), None);
    let err = runner_no_ch
        .run_domain_migration("BackfillProductAnalyticsFromKeptSessions")
        .await
        .err()
        .ok_or("expected ClickHouse required error")?;
    assert!(err.contains("requires ClickHouse"), "{err}");

    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(ds.clickhouse.clone()),
        ds.cache.clone(),
        &env,
        SECRET.to_string(),
        None,
    );

    let project_id = seed_project(pool, "Analytics Platform Proj", None).await?;
    let user_tz = seed_user(pool, "tz@example.com", Some("America/New_York")).await?;
    let user_no_tz = seed_user(pool, "notz@example.com", None).await?;

    // 2. ScheduleRemindersMissedByReminderRuleLookup (Incident, Alert, ScheduledMaintenance)
    let inc_open = Uuid::new_v4();
    let inc_res = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Open', 'o1', '#ef4444', 1, true, false),
                  ($3, 1, $2, 'Resolved', 'r1', '#22c55e', 2, false, true)"#,
    )
    .bind(inc_open)
    .bind(project_id)
    .bind(inc_res)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 's1', '#ef4444', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Outage', 'outage-1', $3, $4)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_open)
    .bind(inc_sev)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule"
           ("_id", "version", "projectId", "name", "reminderIntervalInMinutes", "isEnabled", "criteria")
           VALUES ($1, 1, $2, 'Inc Rule', 15, true, NULL)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    let al_open = Uuid::new_v4();
    let al_res = Uuid::new_v4();
    let al_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Triggered', '#ef4444', 1, true, false),
                  ($3, 1, $2, 'Resolved', '#22c55e', 2, false, true)"#,
    )
    .bind(al_open)
    .bind(project_id)
    .bind(al_res)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'ah1', '#ef4444', 1)"#,
    )
    .bind(al_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'High CPU', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(al_open)
    .bind(al_sev)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertReminderRule"
           ("_id", "version", "projectId", "name", "reminderIntervalInMinutes", "isEnabled", "criteria")
           VALUES ($1, 1, $2, 'Alert Rule', 10, NULL, '{"isEnabled": true}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    let sm_open = Uuid::new_v4();
    let sm_res = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isResolvedState")
           VALUES ($1, 1, $2, 'Scheduled', 'sm-s', '#3b82f6', 1, true, false),
                  ($3, 1, $2, 'Completed', 'sm-c', '#22c55e', 2, false, true)"#,
    )
    .bind(sm_open)
    .bind(project_id)
    .bind(sm_res)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, 'DB Upgrade', 'db-up', $3, now() + interval '1 hour', now() + interval '2 hour')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sm_open)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceReminderRule"
           ("_id", "version", "projectId", "name", "reminderIntervalInMinutes", "isEnabled")
           VALUES ($1, 1, $2, 'SM Rule', 30, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    runner
        .run_domain_migration("ScheduleRemindersMissedByReminderRuleLookup")
        .await?;
    let inc_next_reminder: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextReminderNotificationAt" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert!(
        inc_next_reminder.is_some(),
        "incident reminder should be scheduled"
    );

    // 3. SetWorkspaceSummaryTimezones
    let sum_tz = Uuid::new_v4();
    let sum_utc = Uuid::new_v4();
    sqlx::query(
        r##"INSERT INTO "WorkspaceNotificationSummary"
           ("_id", "version", "projectId", "name", "workspaceType", "channelNames", "summaryType", "summaryItems", "recurringInterval", "createdByUserId", "timezone")
           VALUES
             ($1, 1, $2, 'Daily NY', 'Slack', '["#ops"]'::jsonb, 'Incident', '[]'::jsonb, '{"_type":"Recurring","value":{"intervalType":"Day","intervalCount":{"_type":"PositiveNumber","value":1}}}'::jsonb, $3, NULL),
             ($4, 1, $2, 'Daily UTC', 'Slack', '["#ops"]'::jsonb, 'Incident', '[]'::jsonb, '{"_type":"Recurring","value":{"intervalType":"Day","intervalCount":{"_type":"PositiveNumber","value":1}}}'::jsonb, $5, NULL)"##,
    )
    .bind(sum_tz)
    .bind(project_id)
    .bind(user_tz)
    .bind(sum_utc)
    .bind(user_no_tz)
    .execute(pool)
    .await?;
    runner
        .run_domain_migration("SetWorkspaceSummaryTimezones")
        .await?;
    let tz_ny: Option<String> = sqlx::query_scalar(
        r#"SELECT "timezone" FROM "WorkspaceNotificationSummary" WHERE "_id" = $1"#,
    )
    .bind(sum_tz)
    .fetch_one(pool)
    .await?;
    let tz_fallback: Option<String> = sqlx::query_scalar(
        r#"SELECT "timezone" FROM "WorkspaceNotificationSummary" WHERE "_id" = $1"#,
    )
    .bind(sum_utc)
    .fetch_one(pool)
    .await?;
    assert_eq!(tz_ny.as_deref(), Some("America/New_York"));
    assert_eq!(tz_fallback.as_deref(), Some("UTC"));

    // 4. BackfillLabelNameSortKeys
    let lbl_2 = seed_label(pool, project_id, "tier-2").await?;
    let lbl_10 = seed_label(pool, project_id, "tier-10").await?;
    sqlx::query(r#"UPDATE "Label" SET "nameSortKey" = NULL WHERE "_id" IN ($1, $2)"#)
        .bind(lbl_2)
        .bind(lbl_10)
        .execute(pool)
        .await?;
    runner
        .run_domain_migration("BackfillLabelNameSortKeys")
        .await?;
    let k2: Option<String> =
        sqlx::query_scalar(r#"SELECT "nameSortKey" FROM "Label" WHERE "_id" = $1"#)
            .bind(lbl_2)
            .fetch_one(pool)
            .await?;
    let k10: Option<String> =
        sqlx::query_scalar(r#"SELECT "nameSortKey" FROM "Label" WHERE "_id" = $1"#)
            .bind(lbl_10)
            .fetch_one(pool)
            .await?;
    assert!(
        k2.is_some() && k10.is_some() && k2 < k10,
        "k2={k2:?} k10={k10:?}"
    );

    // 5. SettleOnCallNotificationsStuckBeforeUpgrade + NoteTestPagesAcknowledgedBeforeFirstSteps
    let exec_log_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let ack_time = Utc::now() - Duration::minutes(10);
    // Nobody can read how far the other project is.
    let unreadable = seed_project(pool, "Unreadable", None).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "welcomeChecklistState" = '{"unreadable": 1e400}' WHERE "_id" = $1"#,
    )
    .bind(unreadable)
    .execute(pool)
    .await?;
    for (log, project) in [(exec_log_id, project_id), (Uuid::new_v4(), unreadable)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               ("_id", "version", "projectId", "status", "statusMessage",
                "userNotificationEventType", "acknowledgedByUserId", "acknowledgedAt")
               VALUES ($1, 1, $2, 'Completed', 'ok', 'Test Page', $3, $4)"#,
        )
        .bind(log)
        .bind(project)
        .bind(user_tz)
        .bind(ack_time)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", "version", "projectId", "onCallDutyPolicyExecutionLogId", "status", "statusMessage", "userNotificationEventType")
           VALUES ($1, 1, $2, $3, 'NotificationSent', 'sent', 'Test Page')"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(exec_log_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
           ("_id", "version", "projectId", "userId", "onCallDutyPolicyExecutionLogId",
            "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
            "userNotificationEventType", "acknowledgedByUserId", "acknowledgedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 'Completed', 'acked', 'Test Page', $6, $7)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_no_tz)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .bind(user_no_tz)
    .bind(ack_time + Duration::minutes(1))
    .execute(pool)
    .await?;

    runner
        .run_domain_migration("SettleOnCallNotificationsStuckBeforeUpgrade")
        .await?;
    runner
        .run_domain_migration("NoteTestPagesAcknowledgedBeforeFirstSteps")
        .await?;
    let checklist: Option<Value> =
        sqlx::query_scalar(r#"SELECT "welcomeChecklistState" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_one(pool)
            .await?;
    let acked_ids = checklist
        .as_ref()
        .and_then(|v| v.get("testPageAcknowledgedByUserIds"))
        .and_then(Value::as_array)
        .ok_or("expected testPageAcknowledgedByUserIds in welcomeChecklistState")?;
    assert_eq!(acked_ids.len(), 2);
    let is_as_it_was: bool = sqlx::query_scalar(
        r#"SELECT "welcomeChecklistState" = '{"unreadable": 1e400}' FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(unreadable)
    .fetch_one(pool)
    .await?;
    assert!(is_as_it_was);
    // Second run is a no-op (merge returns None -> tx rollback path)
    runner
        .run_domain_migration("NoteTestPagesAcknowledgedBeforeFirstSteps")
        .await?;

    // 6. BackfillDataObservabilityAttentionColumns
    let store_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "kind", "storeKey")
           VALUES ($1, 1, $2, 'Warehouse', 'Postgres', 'wh-1')"#,
    )
    .bind(store_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let asset_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataAsset"
           ("_id", "version", "projectId", "dataStoreId", "name", "assetKey", "assetKind",
            "lastChangedAt", "updateIntervalInSeconds")
           VALUES ($1, 1, $2, $3, 'orders', 'public.orders', 'Table', now() - interval '2 hours', 3600)"#,
    )
    .bind(asset_id)
    .bind(project_id)
    .bind(store_id)
    .execute(pool)
    .await?;
    let pipe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataPipeline"
           ("_id", "version", "projectId", "pipelineKey", "jobNamespace", "jobName",
            "lastRunStartedAt", "expectedRunIntervalInSeconds")
           VALUES ($1, 1, $2, 'pipe-1', 'etl', 'daily_orders', now() - interval '2 hours', 3600)"#,
    )
    .bind(pipe_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let check_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataCheck"
           ("_id", "version", "projectId", "dataAssetId", "name", "checkType", "isEnabled",
            "lastRunAt", "lastRunStatus")
           VALUES ($1, 1, $2, $3, 'Row Count', 'Volume', true, now(), 'Failed')"#,
    )
    .bind(check_id)
    .bind(project_id)
    .bind(asset_id)
    .execute(pool)
    .await?;

    runner
        .run_domain_migration("BackfillDataObservabilityAttentionColumns")
        .await?;
    let asset_late: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "lateAt" FROM "DataAsset" WHERE "_id" = $1"#)
            .bind(asset_id)
            .fetch_one(pool)
            .await?;
    let pipe_late: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "lateAt" FROM "DataPipeline" WHERE "_id" = $1"#)
            .bind(pipe_id)
            .fetch_one(pool)
            .await?;
    let check_row =
        sqlx::query(r#"SELECT "health", "healthRank" FROM "DataCheck" WHERE "_id" = $1"#)
            .bind(check_id)
            .fetch_one(pool)
            .await?;
    assert!(asset_late.is_some());
    assert!(pipe_late.is_some());
    assert!(check_row.try_get::<Option<String>, _>("health")?.is_some());

    // 7. BackfillProductAnalyticsFromKeptSessions:
    // First with missing tables (default db without Rum tables -> skips cleanly).
    runner
        .run_domain_migration("BackfillProductAnalyticsFromKeptSessions")
        .await?;

    // Now test the full partition backfill end-to-end against a temporary ClickHouse DB!
    let ch_url = ou_testkit::service_url("OU_TEST_CLICKHOUSE_URL")?
        .ok_or("OU_TEST_CLICKHOUSE_URL required")?;
    let temp_db = format!("ou_pa_mig_{}", &Uuid::new_v4().simple().to_string()[..12]);
    let admin_ch = ds.clickhouse.clone();
    admin_ch
        .execute_with_settings(&format!("CREATE DATABASE IF NOT EXISTS {temp_db}"), &[])
        .await?;

    // Ensure RumApplication with custom retention so build_pa_keep_predicate covers non-default apps
    let rum_app_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RumApplication"
           ("_id", "version", "projectId", "name", "slug", "appIdentifier", "productAnalyticsRetentionInMonths")
           VALUES ($1, 1, $2, 'Web App', 'web-app', 'web-app-1', 6)"#,
    )
    .bind(rum_app_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Create minimal matching Local + Distributed/Table schemas in temp_db
    let create_local = format!(
        "CREATE TABLE {temp_db}.RumSessionV1Local (
            projectId String,
            rumApplicationId String,
            sessionId String,
            startTime DateTime64(3, 'UTC'),
            endTime DateTime64(3, 'UTC'),
            durationMs Int64,
            pageCount Int32,
            errorCount Int32,
            rageClickCount Int32,
            deadClickCount Int32,
            errorClickCount Int32,
            refreshRageCount Int32,
            customSignalFrustrationCount Int32,
            identifiedUserKey String,
            visitorId String,
            deviceType String,
            viewportWidth Int32,
            viewportHeight Int32,
            recorderKind String,
            browserName String,
            browserVersion String,
            osName String,
            countryCode String,
            appVersion String,
            entryUrl String,
            routes Array(String),
            isFinalized UInt8,
            isPinnedCopy UInt8,
            retentionDate DateTime('UTC')
        ) ENGINE = MergeTree()
        PARTITION BY toYYYYMMDD(startTime)
        ORDER BY (projectId, rumApplicationId, startTime, sessionId)"
    );
    let create_view =
        format!("CREATE VIEW {temp_db}.RumSessionV1 AS SELECT * FROM {temp_db}.RumSessionV1Local");
    let create_pa_user = format!(
        "CREATE TABLE {temp_db}.RumProductAnalyticsUserV1 (
            projectId String,
            rumApplicationId String,
            personKey String,
            month DateTime('UTC'),
            firstSeen SimpleAggregateFunction(min, DateTime64(3, 'UTC')),
            lastSeen SimpleAggregateFunction(max, DateTime64(3, 'UTC')),
            sessions AggregateFunction(uniq, String),
            deviceType AggregateFunction(argMaxIf, String, DateTime64(3, 'UTC'), UInt8),
            countryCode AggregateFunction(argMaxIf, String, DateTime64(3, 'UTC'), UInt8)
        ) ENGINE = AggregatingMergeTree()
        ORDER BY (projectId, rumApplicationId, personKey, month)"
    );
    let create_pa_session = format!(
        "CREATE TABLE {temp_db}.RumProductAnalyticsSessionV1 (
            projectId String,
            rumApplicationId String,
            startTime DateTime64(3, 'UTC'),
            sessionId String,
            endTime SimpleAggregateFunction(max, DateTime64(3, 'UTC')),
            durationMs SimpleAggregateFunction(max, Int64),
            pageCount SimpleAggregateFunction(max, Int32),
            errorCount SimpleAggregateFunction(max, Int32),
            frustrationCount SimpleAggregateFunction(max, Int32),
            identifiedUserKey SimpleAggregateFunction(max, String),
            visitorId SimpleAggregateFunction(max, String),
            deviceType SimpleAggregateFunction(max, String),
            browserName SimpleAggregateFunction(max, String),
            osName SimpleAggregateFunction(max, String),
            countryCode SimpleAggregateFunction(max, String),
            appVersion SimpleAggregateFunction(max, String),
            entryPage SimpleAggregateFunction(max, String),
            pages SimpleAggregateFunction(groupUniqArrayArray, Array(String)),
            isFinalized SimpleAggregateFunction(max, UInt8),
            replayRetentionDate SimpleAggregateFunction(max, DateTime('UTC'))
        ) ENGINE = AggregatingMergeTree()
        ORDER BY (projectId, rumApplicationId, startTime, sessionId)"
    );

    let run_ch_test = async {
        admin_ch.execute_with_settings(&create_local, &[]).await?;
        admin_ch.execute_with_settings(&create_view, &[]).await?;
        admin_ch.execute_with_settings(&create_pa_user, &[]).await?;
        admin_ch
            .execute_with_settings(&create_pa_session, &[])
            .await?;

        let sess_start = (Utc::now() - Duration::hours(2))
            .format("%Y-%m-%d %H:%M:%S.000")
            .to_string();
        let sess_end = (Utc::now() - Duration::hours(1))
            .format("%Y-%m-%d %H:%M:%S.000")
            .to_string();
        let ret_date = (Utc::now() + Duration::days(30))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let insert_sess = format!(
            "INSERT INTO {temp_db}.RumSessionV1Local VALUES (
                '{project_id}', '{rum_app_id}', 'sess-001',
                toDateTime64('{sess_start}', 3, 'UTC'),
                toDateTime64('{sess_end}', 3, 'UTC'),
                3600000, 3, 1, 1, 0, 0, 0, 0,
                'user-42', 'vis-1', 'desktop', 1440, 900,
                'rrweb', 'Chrome', '120', 'Linux', 'US', '1.0.0',
                'https://app.example.com/home', ['/home', '/settings'],
                1, 0, toDateTime('{ret_date}', 'UTC')
            )"
        );
        admin_ch.execute_with_settings(&insert_sess, &[]).await?;

        let parsed_url = url::Url::parse(&ch_url)?;
        let mut ch_cfg = ClickHouseConfig::new(format!(
            "{}://{}:{}",
            parsed_url.scheme(),
            parsed_url.host_str().unwrap_or("127.0.0.1"),
            parsed_url.port_or_known_default().unwrap_or(8123)
        ));
        ch_cfg.database = temp_db.clone();
        ch_cfg.username = parsed_url.username().to_string();
        ch_cfg.password = parsed_url.password().unwrap_or_default().to_string();
        let temp_ch = ClickHouseClient::new(ch_cfg)?;

        // Use local cache (no valkey) so cutoff/done-through keys are isolated to this test!
        let pa_env = services.env(&[("CLICKHOUSE_CLUSTER_NAME", "default")]);
        // Ensure ou_cron_leases table exists before taking cron lock
        ou_app::workers::ensure_queue(pool).await?;
        let pa_runner = AppDomainDataMigrationRunner::new(
            pool.clone(),
            Some(temp_ch.clone()),
            None,
            &pa_env,
            SECRET.to_string(),
            None,
        );
        pa_runner
            .run_domain_migration("BackfillProductAnalyticsFromKeptSessions")
            .await?;

        let users_out = temp_ch
            .query_with_settings(
                &format!("SELECT count() FROM {temp_db}.RumProductAnalyticsUserV1"),
                &[],
            )
            .await?;
        let sessions_out = temp_ch
            .query_with_settings(
                &format!("SELECT count() FROM {temp_db}.RumProductAnalyticsSessionV1"),
                &[],
            )
            .await?;
        assert_eq!(users_out.trim(), "1");
        assert_eq!(sessions_out.trim(), "1");

        // Second run with same runner skips already-done partition via done_through cache key!
        pa_runner
            .run_domain_migration("BackfillProductAnalyticsFromKeptSessions")
            .await?;
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    }
    .await;

    let _ = admin_ch
        .execute_with_settings(&format!("DROP DATABASE IF EXISTS {temp_db}"), &[])
        .await;
    run_ch_test?;
    Ok(())
}

#[tokio::test]
async fn pre17_access_billing_and_analytics_refusal_conflict_and_retry_paths() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[("BILLING_ENABLED", "false")]);
    let ds = Datastores::connect(&env, LIMIT).await?;
    let pool = &ds.postgres;
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(ds.clickhouse.clone()),
        None,
        &env,
        SECRET.to_string(),
        None,
    );

    let proj = seed_project(pool, "Refusal Acc", None).await?;
    let proj_no_states = seed_project(pool, "No Open States", None).await?;
    let user_id = seed_user(pool, "ref@acc.test", Some("America/New_York")).await?;
    let team_edit = seed_team(pool, proj, "EditTeam", true).await?;
    let team_conflict = seed_team(pool, proj, "ConflictTeam", true).await?;
    let team_pending = seed_team(pool, proj, "PendingTeam", true).await?;
    let lbl = seed_label(pool, proj, "ref-lbl").await?;

    // TeamMember pending invitation + accepted membership -> refuse UPDATE on TeamMember.
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $5, true), ($4, 1, $2, $6, $5, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(team_edit)
    .bind(Uuid::new_v4())
    .bind(user_id)
    .bind(team_pending)
    .execute(pool)
    .await?;

    // TeamPermission & ApiKeyPermission for template-owner copy + telemetry metrics copy/update/conflict!
    let api_key = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey", "expiresAt")
           VALUES ($1, 1, $2, 'RefKey', 'ref-key', $3, now() + interval '30 days')"#,
    )
    .bind(api_key)
    .bind(proj)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;
    let tp_trace_upd = Uuid::new_v4();
    let akp_trace_upd = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
           VALUES
             ($1, 1, $2, $3, 'CreateScheduledMaintenanceOwnerTeam', false, 'All'),
             ($4, 1, $2, $3, 'CreateScheduledMaintenanceOwnerUser', false, 'All'),
             ($5, 1, $2, $3, 'ReadTelemetryServiceTraces', false, 'All'),
             ($6, 1, $2, $7, 'ReadTelemetryServiceTraces', false, 'All'),
             ($8, 1, $2, $7, 'ReadTelemetryServiceMetrics', true, 'All'),
             ($9, 1, $2, $10, 'ReadTelemetryServiceTraces', false, 'All'),
             ($11, 1, $2, $10, 'ReadTelemetryServiceMetrics', false, 'Owned')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(team_edit)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(team_conflict)
    .bind(Uuid::new_v4())
    .bind(tp_trace_upd)
    .bind(team_pending)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
           VALUES
             ($1, 1, $2, $3, 'CreateScheduledMaintenanceOwnerTeam', false),
             ($4, 1, $2, $3, 'CreateScheduledMaintenanceOwnerUser', false),
             ($5, 1, $2, $3, 'ReadTelemetryServiceTraces', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(api_key)
    .bind(Uuid::new_v4())
    .bind(akp_trace_upd)
    .execute(pool)
    .await?;

    refuse_table_op(pool, "TeamPermission", "INSERT", "P0001").await?;
    refuse_table_op(pool, "TeamPermission", "UPDATE", "P0001").await?;
    refuse_table_op(pool, "ApiKeyPermission", "INSERT", "P0001").await?;
    refuse_table_op(pool, "TeamMember", "UPDATE", "P0001").await?;
    runner
        .run_domain_migration("AddScheduledMaintenanceTemplateOwnerPermissions")
        .await?;
    runner
        .run_domain_migration("AcceptPendingTeamInvitationsOfProjectMembers")
        .await?;
    runner
        .run_domain_migration("AddTelemetryServiceMetricsPermissions")
        .await?;
    allow_table_op(pool, "TeamPermission", "INSERT").await?;
    allow_table_op(pool, "TeamPermission", "UPDATE").await?;
    allow_table_op(pool, "ApiKeyPermission", "INSERT").await?;
    allow_table_op(pool, "TeamMember", "UPDATE").await?;

    // Also test ApiKeyPermission UPDATE refusal for AddTelemetryServiceMetricsPermissions!
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ReadTelemetryServiceMetrics', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(api_key)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(akp_trace_upd)
    .bind(lbl)
    .execute(pool)
    .await?;
    refuse_table_op(pool, "ApiKeyPermission", "UPDATE", "P0001").await?;
    runner
        .run_domain_migration("AddTelemetryServiceMetricsPermissions")
        .await?;
    allow_table_op(pool, "ApiKeyPermission", "UPDATE").await?;

    // RedactLatestIncomingRequests: Monitor UPDATE refusal.
    let ms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Up', 'ref-up', '#22c55e', 1)"#,
    )
    .bind(ms_id)
    .bind(proj)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "incomingMonitorRequest")
           VALUES ($1, 1, $2, 'IncReq', 'inc-req', 'Incoming Request', $3, '{"requestHeaders":{"authorization":"Bearer tok"}}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(ms_id)
    .execute(pool)
    .await?;
    refuse_table_op(pool, "Monitor", "UPDATE", "P0001").await?;
    runner
        .run_domain_migration("RedactLatestIncomingRequests")
        .await?;
    allow_table_op(pool, "Monitor", "UPDATE").await?;

    // pre17_analytics_platform refusal & edge paths:
    // 1. ScheduleRemindersMissedByReminderRuleLookup: project with NO open states + project with ONLY open state (resolved_order=None -> `_ => true`) + Incident UPDATE refusal.
    let inc_open = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'OpenOnly', 'oo-1', '#ef4444', 1, true, false)"#,
    )
    .bind(inc_open)
    .bind(proj)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev', 'ref-sev', '#ef4444', 1)"#,
    )
    .bind(inc_sev)
    .bind(proj)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'RefInc', 'ref-inc-a', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(inc_open)
    .bind(inc_sev)
    .execute(pool)
    .await?;
    for pid in [proj, proj_no_states] {
        sqlx::query(
            r#"INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "reminderIntervalInMinutes", "isEnabled")
               VALUES ($1, 1, $2, 'R', 15, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .execute(pool)
        .await?;
    }
    refuse_table_op(pool, "Incident", "UPDATE", "P0001").await?;
    runner
        .run_domain_migration("ScheduleRemindersMissedByReminderRuleLookup")
        .await?;
    allow_table_op(pool, "Incident", "UPDATE").await?;

    // 2. SetWorkspaceSummaryTimezones & BackfillLabelNameSortKeys UPDATE refusals.
    sqlx::query(
        r##"INSERT INTO "WorkspaceNotificationSummary"
           ("_id", "version", "projectId", "name", "workspaceType", "channelNames", "summaryType", "summaryItems", "recurringInterval", "createdByUserId", "timezone")
           VALUES ($1, 1, $2, 'RefSum', 'Slack', '["#ops"]'::jsonb, 'Incident', '[]'::jsonb, '{"_type":"Recurring","value":{"intervalType":"Day","intervalCount":{"_type":"PositiveNumber","value":1}}}'::jsonb, $3, NULL)"##,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(r#"UPDATE "Label" SET "nameSortKey" = NULL WHERE "_id" = $1"#)
        .bind(lbl)
        .execute(pool)
        .await?;
    refuse_table_op(pool, "WorkspaceNotificationSummary", "UPDATE", "P0001").await?;
    refuse_table_op(pool, "Label", "UPDATE", "P0001").await?;
    runner
        .run_domain_migration("SetWorkspaceSummaryTimezones")
        .await?;
    runner
        .run_domain_migration("BackfillLabelNameSortKeys")
        .await?;
    allow_table_op(pool, "WorkspaceNotificationSummary", "UPDATE").await?;
    allow_table_op(pool, "Label", "UPDATE").await?;

    // 3. BackfillDataObservabilityAttentionColumns: retry & error paths on DataPipeline & DataCheck!
    let store_id = Uuid::new_v4();
    let asset_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "kind", "storeKey")
           VALUES ($1, 1, $2, 'WH', 'Postgres', 'wh-ref')"#,
    )
    .bind(store_id)
    .bind(proj)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "name", "assetKey", "assetKind", "lastChangedAt", "updateIntervalInSeconds")
           VALUES ($1, 1, $2, $3, 'tbl', 'public.tbl', 'Table', now() - interval '2 hours', 3600)"#,
    )
    .bind(asset_id)
    .bind(proj)
    .bind(store_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "pipelineKey", "jobNamespace", "jobName", "lastRunStartedAt", "expectedRunIntervalInSeconds")
           VALUES ($1, 1, $2, 'p-ref', 'etl', 'job', now() - interval '2 hours', 3600)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataAssetId", "name", "checkType", "isEnabled", "lastRunAt", "lastRunStatus")
           VALUES ($1, 1, $2, $3, 'Chk', 'Volume', true, now(), 'Failed')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(asset_id)
    .execute(pool)
    .await?;

    refuse_table_op(pool, "DataPipeline", "UPDATE", "P0001").await?;
    let pipe_err = runner
        .run_domain_migration("BackfillDataObservabilityAttentionColumns")
        .await;
    allow_table_op(pool, "DataPipeline", "UPDATE").await?;
    assert!(pipe_err.is_err());

    refuse_table_op(pool, "DataCheck", "UPDATE", "P0001").await?;
    runner
        .run_domain_migration("BackfillDataObservabilityAttentionColumns")
        .await?;
    allow_table_op(pool, "DataCheck", "UPDATE").await?;

    // Temporarily rename DataCheck so the DataCheck page SELECT exercises its 3-attempt retry & Err return!
    sqlx::query(r#"ALTER TABLE "DataCheck" RENAME TO "DataCheck_tmp_missing""#)
        .execute(pool)
        .await?;
    let check_err = runner
        .run_domain_migration("BackfillDataObservabilityAttentionColumns")
        .await;
    sqlx::query(r#"ALTER TABLE "DataCheck_tmp_missing" RENAME TO "DataCheck""#)
        .execute(pool)
        .await?;
    assert!(check_err.is_err());

    // 4. NotifyOwnersOfStoppedApiKeysAndScim edge branches:
    //    - NULL plan, unknown plan, Growth with API key only (scim_count==0), Free with API key only + no owners,
    //    - Free with API key only + owner (Project UPDATE refused -> already claimed -> unclaimed API-key-only subject).
    let proj_null_plan = seed_project(pool, "Null Plan", None).await?;
    let proj_unknown_plan = seed_project(pool, "Unknown Plan", Some("price_bogus")).await?;
    let proj_growth_key_only =
        seed_project(pool, "Growth Key Only", Some("price_growth_m")).await?;
    let proj_free_no_owner = seed_project(pool, "Free No Owner", Some("price_free_m")).await?;
    let proj_free_key_only = seed_project(pool, "Free Key Only", Some("price_free_m")).await?;
    let proj_free_claimed = seed_project(pool, "Free Claimed", Some("price_free_m")).await?;
    sqlx::query(r#"UPDATE "Project" SET "planCutoffNoticeSentAt" = now() WHERE "_id" = $1"#)
        .bind(proj_free_claimed)
        .execute(pool)
        .await?;

    for (idx, pid) in [
        proj_null_plan,
        proj_unknown_plan,
        proj_growth_key_only,
        proj_free_no_owner,
        proj_free_key_only,
        proj_free_claimed,
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey", "expiresAt")
               VALUES ($1, 1, $2, $3, $4, $5, now() + interval '30 days')"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(format!("Key{idx}"))
        .bind(format!("key-edge-{idx}"))
        .bind(Uuid::new_v4())
        .execute(pool)
        .await?;
    }
    for pid in [proj_free_key_only, proj_free_claimed] {
        let own_team = seed_team(pool, pid, "Owners", true).await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(own_team)
        .bind(user_id)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
               VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(own_team)
        .execute(pool)
        .await?;
    }

    let env_billing = services.env(&[
        ("BILLING_ENABLED", "true"),
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,1,0,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,2,20,200",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_m,price_scale_y,3,50,500",
        ),
    ]);
    let runner_billing = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(ds.clickhouse.clone()),
        None,
        &env_billing,
        SECRET.to_string(),
        None,
    );
    refuse_table_op(pool, "Project", "UPDATE", "P0001").await?;
    let cutoff_err = runner_billing
        .run_domain_migration("NotifyOwnersOfStoppedApiKeysAndScim")
        .await;
    allow_table_op(pool, "Project", "UPDATE").await?;
    assert!(
        cutoff_err.as_ref().is_err_and(|err| {
            let msg = err.to_string();
            msg.contains("NotifyOwnersOfStoppedApiKeysAndScim")
                && msg.contains(&proj_free_key_only.to_string())
        }),
        "expected Project UPDATE refusal to propagate from NotifyOwnersOfStoppedApiKeysAndScim, got {cutoff_err:?}"
    );
    runner_billing
        .run_domain_migration("NotifyOwnersOfStoppedApiKeysAndScim")
        .await?;

    Ok(())
}

/// A right without labels reaches the whole project, so a step that copies a labelled one saves
/// both or neither, and gives it when it runs again.
#[tokio::test]
async fn a_copied_right_is_never_given_without_its_labels() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[("BILLING_ENABLED", "false")]);
    let ds = Datastores::connect(&env, LIMIT).await?;
    let pool = &ds.postgres;
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(ds.clickhouse.clone()),
        None,
        &env,
        SECRET.to_string(),
        None,
    );

    let project = seed_project(pool, "Labelled rights", None).await?;
    let label = seed_label(pool, project, "production").await?;
    let team = seed_team(pool, project, "Operators", true).await?;
    let api_key: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ApiKey" ("version", "projectId", "name", "slug", "apiKey", "expiresAt")
           VALUES (1, $1, 'Operators', 'operators', gen_random_uuid(), now() + interval '30 days')
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let holders = [
        ("TeamPermission", "teamId", "teamPermissionId", team),
        (
            "ApiKeyPermission",
            "apiKeyId",
            "apiKeyPermissionId",
            api_key,
        ),
    ];
    for (rights, holder_column, right_column, holder) in holders {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"WITH held AS (
                   INSERT INTO "{rights}" ("version", "projectId", "{holder_column}", "permission")
                   SELECT 1, $1, $2, unnest(ARRAY[
                       'CreateScheduledMaintenanceOwnerTeam', 'ReadTelemetryServiceTraces'
                   ])
                   RETURNING "_id"
               )
               INSERT INTO "{rights}Label" ("{right_column}", "labelId")
               SELECT "_id", $3 FROM held"#
        )))
        .bind(project)
        .bind(holder)
        .bind(label)
        .execute(pool)
        .await?;
        refuse_table_op(pool, &format!("{rights}Label"), "INSERT", "P0001").await?;
    }

    for labels_are_saved in [false, true] {
        if labels_are_saved {
            for (rights, ..) in holders {
                allow_table_op(pool, &format!("{rights}Label"), "INSERT").await?;
            }
        }
        for step in [
            "AddScheduledMaintenanceTemplateOwnerPermissions",
            "AddTelemetryServiceMetricsPermissions",
        ] {
            runner.run_domain_migration(step).await?;
        }
        let expected = if labels_are_saved {
            vec![
                "CreateScheduledMaintenanceOwnerTeam",
                "CreateScheduledMaintenanceTemplateOwnerTeam",
                "ReadTelemetryServiceMetrics",
                "ReadTelemetryServiceTraces",
            ]
        } else {
            vec![
                "CreateScheduledMaintenanceOwnerTeam",
                "ReadTelemetryServiceTraces",
            ]
        };
        for (rights, holder_column, right_column, holder) in holders {
            let held: Vec<(String, Vec<Uuid>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT held."permission", ARRAY(
                       SELECT "labelId" FROM "{rights}Label" WHERE "{right_column}" = held."_id"
                   )
                   FROM "{rights}" held WHERE held."{holder_column}" = $1 ORDER BY 1"#
            )))
            .bind(holder)
            .fetch_all(pool)
            .await?;
            let expected: Vec<(String, Vec<Uuid>)> = expected
                .iter()
                .map(|permission| (permission.to_string(), vec![label]))
                .collect();
            assert_eq!(held, expected, "{rights}, labels saved: {labels_are_saved}");
        }
    }
    Ok(())
}
