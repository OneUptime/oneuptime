use super::notifications_and_certs::*;
use super::permissions_and_invites::*;
use super::redaction_and_keys::*;
use super::*;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};

#[test]
fn plan_metric_permission_copies_respects_owned_scope_and_labelled_block_conflicts() {
    let project = Uuid::new_v4();
    let team_copy = Uuid::new_v4();
    let team_conflict = Uuid::new_v4();
    let team_owned = Uuid::new_v4();
    let label = Uuid::new_v4();

    let grants = vec![
        MetricPermissionGrant {
            row_id: Some(Uuid::new_v4()),
            grantee_id: team_copy,
            project_id: project,
            permission: READ_TRACES_PERM.to_string(),
            is_block: false,
            scope: Some("All".to_string()),
            label_ids: vec![label],
        },
        MetricPermissionGrant {
            row_id: Some(Uuid::new_v4()),
            grantee_id: team_conflict,
            project_id: project,
            permission: READ_TRACES_PERM.to_string(),
            is_block: false,
            scope: Some("All".to_string()),
            label_ids: vec![label],
        },
        MetricPermissionGrant {
            row_id: Some(Uuid::new_v4()),
            grantee_id: team_conflict,
            project_id: project,
            permission: READ_METRICS_PERM.to_string(),
            is_block: true,
            scope: Some("All".to_string()),
            label_ids: vec![label],
        },
        MetricPermissionGrant {
            row_id: Some(Uuid::new_v4()),
            grantee_id: team_owned,
            project_id: project,
            permission: READ_TRACES_PERM.to_string(),
            is_block: false,
            scope: Some("Owned".to_string()),
            label_ids: vec![label],
        },
    ];

    let plan = plan_metric_permission_copies(&grants);
    assert_eq!(plan.conflicts, 1);
    assert_eq!(plan.copies.len(), 2);
    let owned_copy = plan.copies.iter().find(|c| c.grantee_id == team_owned);
    assert!(owned_copy.is_some_and(|c| c.label_ids.is_empty()));
    let labelled_copy = plan.copies.iter().find(|c| c.grantee_id == team_copy);
    assert!(labelled_copy.is_some_and(|c| c.label_ids == vec![label]));
}

#[tokio::test]
async fn pre17_access_billing_cursor_pagination_and_billing_switches(
) -> Result<(), Box<dyn std::error::Error>> {
    crate::test_logged();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let billing_env = ou_config::EnvSource::from_pairs([("BILLING_ENABLED", "true")]);
    let deps = ExecutorDeps::new(pool.clone(), service, Arc::new(LocalCacheBackend::new(32)))
        .with_env(billing_env);

    migrate_to_metered_subscription(&deps).await?;
    update_active_monitor_count_to_billing_provider(&deps).await?;

    let project_id = Uuid::new_v4();
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let team1 = Uuid::new_v4();
    let team2 = Uuid::new_v4();
    let sp = Uuid::new_v4();
    let dom1 = Uuid::new_v4();
    let dom2 = Uuid::new_v4();
    let ms = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'AccPag', 'acc-pag')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified")
           VALUES
             ($1, 1, 'acc1@example.com', 'acc1', true),
             ($2, 1, 'acc2@example.com', 'acc2', true)"#,
    )
    .bind(u1)
    .bind(u2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES
             ($1, 1, $3, 'T1', 'acc-t1'),
             ($2, 1, $3, 'T2', 'acc-t2')"#,
    )
    .bind(team1)
    .bind(team2)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for uid in [u1, u2] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES
                 ($1, 1, $3, $4, $6, true),
                 ($2, 1, $3, $5, $6, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team1)
        .bind(team2)
        .bind(uid)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'SP', 'acc-sp')"#,
    )
    .bind(sp)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "domainVerificationText", "isVerified")
           VALUES
             ($1, 1, $3, 'a.example.test', 'a-example-test', 'verify-a', true),
             ($2, 1, $3, 'b.example.test', 'b-example-test', 'verify-b', true)"#,
    )
    .bind(dom1)
    .bind(dom2)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "domainId", "statusPageId", "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified", "isCustomCertificate", "isSslOrdered", "isSslProvisioned")
           VALUES
             ($1, 1, $3, $4, $6, 's1', 's1.a.example.test', 'tok1', false, true, false, false),
             ($2, 1, $3, $5, $6, 's2', 's2.b.example.test', 'tok2', false, true, false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(dom1)
    .bind(dom2)
    .bind(sp)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug")
           VALUES
             ($1, 1, $3, 'S1', 'acc-s1'),
             ($2, 1, $3, 'S2', 'acc-s2')"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Up', 'ap-up', '#22c55e', 1, true)"#,
    )
    .bind(ms)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "incomingMonitorRequest")
           VALUES
             ($1, 1, $3, 'Inc1', 'inc1', 'Incoming Request', $4, '{"requestHeaders":{"authorization":"Bearer secret"}}'::jsonb),
             ($2, 1, $3, 'Inc2', 'inc2', 'Incoming Request', $4, '{"requestHeaders":{"authorization":"Bearer secret2"}}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ms)
    .execute(&pool)
    .await?;

    migrate_default_user_notification_rule_with_page_size(&deps, 1).await?;
    generate_new_certs_for_status_page_with_page_size(&deps, 1).await?;
    refresh_on_call_schedules_to_add_current_user_on_roster_with_page_size(
        &deps,
        "test-secret",
        None,
        1,
    )
    .await?;
    accept_pending_team_invitations_of_project_members_with_page_size(&deps, 1).await?;
    redact_latest_incoming_requests_with_page_size(&pool, 1).await?;

    let still_pending: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember" WHERE "projectId" = $1 AND "hasAcceptedInvitation" = false"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(still_pending, 0);

    // Billing-enabled no-op logging branches
    let mut billing_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&deps.service),
        Arc::clone(&deps.cache),
    );
    billing_deps.env = Arc::new(EnvSource::from_pairs([("BILLING_ENABLED", "true")]));
    migrate_to_metered_subscription(&billing_deps).await?;
    update_active_monitor_count_to_billing_provider(&billing_deps).await?;

    // GrantReadMetricsToTraceReaders: seed TeamPermission + ApiKeyPermission with ReadTraces -> copies ReadMetrics
    let team_id = Uuid::new_v4();
    let api_key_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'TraceTeam', 'trace-team')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, $4, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(READ_TRACES_PERM)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey", "expiresAt")
           VALUES ($1, 1, $2, 'TraceKey', 'trace-key', $3, now() + interval '30 days')"#,
    )
    .bind(api_key_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, $4, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(api_key_id)
    .bind(READ_TRACES_PERM)
    .execute(&pool)
    .await?;
    add_telemetry_service_metrics_permissions(&deps).await?;
    let metric_team_perms: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamPermission" WHERE "teamId" = $1 AND "permission" = $2"#,
    )
    .bind(team_id)
    .bind(READ_METRICS_PERM)
    .fetch_one(&pool)
    .await?;
    assert_eq!(metric_team_perms, 1);

    // Dead-pool error paths across access/billing migrations
    let dead_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(25))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    let dead_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let dead_deps = ExecutorDeps::new(
        dead_pool.clone(),
        dead_service,
        Arc::new(LocalCacheBackend::new(8)),
    );
    assert!(migrate_default_user_notification_rule(&dead_deps)
        .await
        .is_err());
    assert!(generate_new_certs_for_status_page(&dead_deps)
        .await
        .is_err());
    assert!(
        refresh_on_call_schedules_to_add_current_user_on_roster(&dead_deps, "sec", None)
            .await
            .is_err()
    );
    assert!(
        add_scheduled_maintenance_template_owner_permissions(&dead_deps)
            .await
            .is_err()
    );
    assert!(
        accept_pending_team_invitations_of_project_members(&dead_deps)
            .await
            .is_err()
    );
    assert!(add_telemetry_service_metrics_permissions(&dead_deps)
        .await
        .is_err());
    assert!(redact_latest_incoming_requests(&dead_pool).await.is_err());
    // MaskWebhookAddressesInLogs logs and returns Ok(()) even when a page fails
    mask_webhook_addresses_in_logs(&dead_pool).await?;
    Ok(())
}

/// Regression for #21808 (Site 4): `AddScheduledMaintenanceTemplateOwnerPermissions` EXISTS
/// queries propagate DB failures as `Err` (never `Ok(true)`), and
/// `NotifyOwnersOfStoppedApiKeysAndScim` returns `Err` when a per-project read/claim fails
/// instead of silently marking the migration done.
#[tokio::test]
async fn pre17_access_billing_repairs_return_err_on_failed_reads(
) -> Result<(), Box<dyn std::error::Error>> {
    let dead_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(25))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    assert!(team_permission_exists(
        &dead_pool,
        Uuid::new_v4(),
        "CreateScheduledMaintenanceTemplateOwnerTeam",
        false
    )
    .await
    .is_err());
    assert!(api_key_permission_exists(
        &dead_pool,
        Uuid::new_v4(),
        "CreateScheduledMaintenanceTemplateOwnerTeam",
        false
    )
    .await
    .is_err());

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId")
           VALUES ($1, 1, 'Cutoff Test', $2, 'plan_free')"#,
    )
    .bind(project_id)
    .bind(format!("cutoff-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let api_key_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey", "expiresAt")
           VALUES ($1, 1, $2, 'Active Key', $3, 'secret-val', NOW() + INTERVAL '30 days')"#,
    )
    .bind(api_key_id)
    .bind(project_id)
    .bind(format!("active-key-{}", api_key_id.simple()))
    .execute(&pool)
    .await?;
    // Break the per-project owner lookup while the initial UNION and Project SELECT still succeed.
    sqlx::query(r#"DROP TABLE "TeamPermission" CASCADE"#)
        .execute(&pool)
        .await?;

    let mut env = EnvSource::new();
    env.set("BILLING_ENABLED", "true");
    env.set(
        "SUBSCRIPTION_PLAN_FREE",
        "Free,plan_free,plan_free_y,0,0,1,0",
    );
    env.set(
        "SUBSCRIPTION_PLAN_GROWTH",
        "Growth,plan_growth,plan_growth_y,10,100,2,0",
    );
    env.set(
        "SUBSCRIPTION_PLAN_SCALE",
        "Scale,plan_scale,plan_scale_y,20,200,3,0",
    );
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let deps = ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(8))).with_env(env);
    let Err(err) = notify_owners_of_stopped_api_keys_and_scim(&deps).await else {
        return Err("failed per-project read must return Err so the migration retries".into());
    };
    assert!(
        err.contains("could not be read or claimed"),
        "unexpected error: {err}"
    );
    Ok(())
}
