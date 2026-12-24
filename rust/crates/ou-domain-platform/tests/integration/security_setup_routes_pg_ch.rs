//! Live PostgreSQL + ClickHouse integration tests for the three Security Events setup routes:
//! - `POST /api/security-case/setup/status`
//! - `POST /api/security-case/setup/turn-on-recommended`
//! - `POST /api/security-case/setup/test`

use crate::common;
use crate::common::{member_headers, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, Statement};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_rule_library::SETUP_TEST_DETECTION_RULE_ID;
use ou_domain_platform::security_setup::{
    SETUP_TEST_EVENT_COUNT, SETUP_TEST_PRODUCT_NAME, SETUP_TEST_SOURCE_IP,
};
use ou_domain_platform::state::*;
use ou_domain_platform::testing::follow_ups::run_follow_ups;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

fn build_state(
    pool: &PgPool,
    ch: Option<ClickHouseClient>,
    is_enterprise_edition: bool,
) -> TestResult<Arc<PlatformDomainState>> {
    let config = PlatformConfig {
        is_enterprise_edition,
        ..PlatformConfig::default()
    };
    let mut store = PgPlatformStore::new(pool.clone(), &config);
    if let Some(ch) = ch {
        store = store.with_clickhouse(ch);
    }
    let mut registry = PgHookRegistry::new();
    register_model_hooks(
        &mut registry,
        &SecurityDataHookDeps {
            postgres: Some(pool.clone()),
            ..SecurityDataHookDeps::default()
        },
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    ));
    let mut state = PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    state.hooked_service = Some(service);
    Ok(Arc::new(state))
}

async fn seed_project_with_case_values(pool: &PgPool) -> TestResult<Uuid> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "name", "slug", "version", "defaultTelemetryRetentionInDays",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 'Security Setup Test', $2, 1, 15, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("sec-setup-{}", project_id.simple()))
    .execute(pool)
    .await?;

    // Seed built-in SecurityCasePriority rows (Critical, High, Medium, Low, Informational).
    for (idx, (name, col, color)) in [
        ("Critical", "isCriticalPriority", "#dc2626"),
        ("High", "isHighPriority", "#ea580c"),
        ("Medium", "isMediumPriority", "#eab308"),
        ("Low", "isLowPriority", "#2563eb"),
        ("Informational", "isInformationalPriority", "#6b7280"),
    ]
    .iter()
    .enumerate()
    {
        let id = Uuid::new_v4();
        let sql = format!(
            r#"INSERT INTO "SecurityCasePriority" (
                   "_id", "projectId", "name", "slug", "color", "order", "{col}",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, $6, TRUE, 1, 'System', NOW(), NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id)
            .bind(*name)
            .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
            .bind(*color)
            .bind((idx + 1) as i32)
            .execute(pool)
            .await?;
    }

    // Seed built-in SecurityCaseStatus rows (New, Acknowledged, Contained, Closed).
    for (idx, (name, col, color)) in [
        ("New", "isNewStatus", "#ef4444"),
        ("Acknowledged", "isAcknowledgedStatus", "#f59e0b"),
        ("Contained", "isContainedStatus", "#3b82f6"),
        ("Closed", "isClosedStatus", "#10b981"),
    ]
    .iter()
    .enumerate()
    {
        let id = Uuid::new_v4();
        let sql = format!(
            r#"INSERT INTO "SecurityCaseStatus" (
                   "_id", "projectId", "name", "slug", "color", "order", "{col}",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, $6, TRUE, 1, 'System', NOW(), NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id)
            .bind(*name)
            .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
            .bind(*color)
            .bind((idx + 1) as i32)
            .execute(pool)
            .await?;
    }

    Ok(project_id)
}

async fn post_as(
    state: &Arc<PlatformDomainState>,
    project_id: Uuid,
    permissions: &str,
    path: &str,
    body: Value,
) -> TestResult<HttpResponse> {
    let user_id = Uuid::new_v4().to_string();
    send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        path,
        &member_headers(&user_id, &project_id.to_string(), permissions),
        &body,
    )
    .await
}

#[tokio::test]
async fn turn_on_recommended_and_status_are_idempotent_and_report_scrub_and_rules() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = fresh_clickhouse_tables(&["SecurityEventItemV1"]).await? else {
        return Ok(());
    };
    let project_id = seed_project_with_case_values(&pool).await?;
    let state = build_state(&pool, Some(ch_client.clone()), false)?;

    // 1. Initial status: nothing enabled, all 27 recommended rules reported as not added.
    let initial = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/status",
        json!({}),
    )
    .await?;
    assert_eq!(initial.status, StatusCode::OK);
    let initial_json = initial.json()?;
    assert_eq!(initial_json["logsSourceEnabled"], json!(false));
    assert_eq!(initial_json["telemetrySourcesEnabled"], json!(0));
    assert_eq!(initial_json["enabledRules"], json!(0));
    assert_eq!(initial_json["recommendedRules"], json!(27));
    assert_eq!(initial_json["recommendedRulesOn"], json!(0));
    assert_eq!(
        initial_json["recommendedRulesNotAdded"]
            .as_array()
            .map(Vec::len),
        Some(27)
    );
    assert_eq!(initial_json["enabledPlaybooks"], json!(0));
    assert_eq!(initial_json["addressScrubRules"], json!([]));

    // 2. Turn on recommended on Community Edition without CloudConnection:
    //    logs + 3 telemetry sources (traces, network-flows, rum-sessions) + 27 rules + 1 playbook.
    let first = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/turn-on-recommended",
        json!({}),
    )
    .await?;
    let first_json = first.json()?;
    assert_eq!(first.status, StatusCode::OK, "body: {first_json}");
    assert_eq!(first_json["logsTurnedOn"], json!(true));
    assert_eq!(first_json["telemetrySourcesTurnedOn"], json!(3));
    assert_eq!(first_json["rulesAdded"], json!(27));
    assert_eq!(first_json["rulesTurnedOn"], json!(0));
    assert_eq!(first_json["playbookAdded"], json!(true));
    assert_eq!(first_json["playbookTurnedOn"], json!(false));
    assert_eq!(first_json["problems"], json!([]));

    // Verify Enrich New Cases playbook was created with the project's High priority id.
    let high_priority_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCasePriority"
           WHERE "projectId" = $1 AND "isHighPriority" = TRUE AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let pb_steps: Value = sqlx::query_scalar(
        r#"SELECT "steps" FROM "SecurityPlaybook"
           WHERE "projectId" = $1 AND "name" = 'Enrich New Cases' AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        pb_steps[0]["config"]["raisePriorityToId"],
        json!(high_priority_id.to_string())
    );

    // 3. Second click is completely idempotent.
    let second = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/turn-on-recommended",
        json!({}),
    )
    .await?;
    assert_eq!(second.status, StatusCode::OK);
    let second_json = second.json()?;
    assert_eq!(second_json["logsTurnedOn"], json!(false));
    assert_eq!(second_json["telemetrySourcesTurnedOn"], json!(0));
    assert_eq!(second_json["rulesAdded"], json!(0));
    assert_eq!(second_json["rulesTurnedOn"], json!(0));
    assert_eq!(second_json["playbookAdded"], json!(false));
    assert_eq!(second_json["playbookTurnedOn"], json!(false));
    assert_eq!(second_json["problems"], json!([]));

    // 4. Turn off one rule and the playbook; clicking again turns them back on without duplicating.
    let brute_rule_id: Uuid = sqlx::query_scalar(
        r#"UPDATE "DetectionRule" SET "isEnabled" = FALSE
           WHERE "projectId" = $1 AND "sigmaRuleYaml" LIKE $2
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("%id: {SETUP_TEST_DETECTION_RULE_ID}%"))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "SecurityPlaybook" SET "isEnabled" = FALSE
           WHERE "projectId" = $1 AND "name" = 'Enrich New Cases'"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let reenable = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/turn-on-recommended",
        json!({}),
    )
    .await?;
    assert_eq!(reenable.status, StatusCode::OK);
    let reenable_json = reenable.json()?;
    assert_eq!(reenable_json["rulesAdded"], json!(0));
    assert_eq!(reenable_json["rulesTurnedOn"], json!(1));
    assert_eq!(reenable_json["playbookAdded"], json!(false));
    assert_eq!(reenable_json["playbookTurnedOn"], json!(true));

    // Mark that rule as addedByOneUptimeAt recently and insert a LogScrubRule that redacts IPs.
    sqlx::query(r#"UPDATE "DetectionRule" SET "addedByOneUptimeAt" = $2 WHERE "_id" = $1"#)
        .bind(brute_rule_id)
        .bind(Utc::now() - Duration::days(2))
        .execute(&pool)
        .await?;
    let scrub_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LogScrubRule" (
               "_id", "projectId", "name", "patternType", "scrubAction", "fieldsToScrub",
               "isEnabled", "sortOrder", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Hide client IPs', 'ipAddress', 'redact', 'both', TRUE, 1, 1, 'System', NOW(), NOW())"#,
    )
    .bind(scrub_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let after = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/status",
        json!({}),
    )
    .await?;
    assert_eq!(after.status, StatusCode::OK);
    let after_json = after.json()?;
    assert_eq!(after_json["logsSourceEnabled"], json!(true));
    assert_eq!(after_json["telemetrySourcesEnabled"], json!(3));
    assert_eq!(after_json["enabledRules"], json!(27));
    assert_eq!(after_json["recommendedRulesOn"], json!(27));
    assert_eq!(after_json["recommendedRulesNotAdded"], json!([]));
    assert_eq!(after_json["enabledPlaybooks"], json!(1));
    assert_eq!(
        after_json["rulesAddedByOneUptime"][0]["libraryRuleId"],
        json!(SETUP_TEST_DETECTION_RULE_ID)
    );
    assert_eq!(
        after_json["addressScrubRules"],
        json!([{
            "signal": "log",
            "ruleId": scrub_id.to_string(),
            "ruleName": "Hide client IPs",
            "scrubAction": "redact",
        }])
    );

    // 5. Enterprise Edition also enables `audit-log` telemetry source.
    let ee_state = build_state(&pool, Some(ch_client.clone()), true)?;
    let ee_turn_on = post_as(
        &ee_state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/turn-on-recommended",
        json!({ "detections": false, "playbook": false }),
    )
    .await?;
    assert_eq!(ee_turn_on.status, StatusCode::OK);
    assert_eq!(ee_turn_on.json()?["telemetrySourcesTurnedOn"], json!(1));
    let audit_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "SecurityTelemetrySource"
           WHERE "projectId" = $1 AND "kind" = 'audit-log' AND "isEnabled" = TRUE AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audit_count, 1);

    Ok(())
}

#[tokio::test]
async fn setup_test_runs_pipeline_end_to_end_and_stays_inside_oneuptime() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = fresh_clickhouse_tables(&["SecurityEventItemV1"]).await? else {
        return Ok(());
    };
    let project_id = seed_project_with_case_values(&pool).await?;
    let state = build_state(&pool, Some(ch_client.clone()), false)?;

    // Create two CaseOpened playbooks: one staying inside OneUptime, one leaving OneUptime.
    let inside_pb = Uuid::new_v4();
    let outside_pb = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" (
               "_id", "projectId", "name", "isEnabled", "trigger", "steps",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, $3, 'Inside Only', TRUE, 'Case Opened', $4, 1, 'System', NOW(), NOW()),
           ($2, $3, 'Leaves OneUptime', TRUE, 'Case Opened', $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(inside_pb)
    .bind(outside_pb)
    .bind(project_id)
    .bind(json!([{ "id": "s1", "action": "Add Case Note", "config": { "note": "hi" } }]))
    .bind(json!([{ "id": "s2", "action": "Send Email", "config": {} }]))
    .execute(&pool)
    .await?;

    // Run setup test: adds brute force rule, writes 12 events, opens a case.
    let run1 = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/test",
        json!({}),
    )
    .await?;
    let run1_json = run1.json()?;
    assert_eq!(run1.status, StatusCode::OK, "body: {run1_json}");
    assert_eq!(run1_json["eventsSent"], json!(SETUP_TEST_EVENT_COUNT));
    assert_eq!(run1_json["ruleAdded"], json!(true));
    let case_id_str = run1_json["caseId"].as_str().unwrap_or("");
    assert!(!case_id_str.is_empty(), "expected caseId in {run1_json}");
    let case_id = Uuid::parse_str(case_id_str)?;

    // Verify ClickHouse holds the 12 setup test events and NO Detection Findings (classUid = 2004).
    let ch_events = ch_client
        .query_statement_json_values(
            &Statement::from_sql(format!(
                "SELECT count() AS cnt FROM {}.SecurityEventItemV1 WHERE projectId = '{}' AND productName = '{}'",
                ch_client.database(),
                project_id,
                SETUP_TEST_PRODUCT_NAME
            )),
            &ou_db_ch::QuerySettings::interactive(),
        )
        .await?;
    assert_eq!(
        ch_events[0]["cnt"]
            .as_str()
            .and_then(|s| s.parse::<usize>().ok())
            .or_else(|| ch_events[0]["cnt"].as_u64().map(|n| n as usize)),
        Some(SETUP_TEST_EVENT_COUNT)
    );
    let ch_findings = ch_client
        .query_statement_json_values(
            &Statement::from_sql(format!(
                "SELECT count() AS cnt FROM {}.SecurityEventItemV1 WHERE projectId = '{}' AND classUid = 2004",
                ch_client.database(),
                project_id,
            )),
            &ou_db_ch::QuerySettings::interactive(),
        )
        .await?;
    assert_eq!(
        ch_findings[0]["cnt"]
            .as_str()
            .and_then(|s| s.parse::<usize>().ok())
            .or_else(|| ch_findings[0]["cnt"].as_u64().map(|n| n as usize)),
        Some(0)
    );

    // Verify NO Entity Risk was recorded for the setup test IP.
    let risk_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "SecurityEntityRisk"
           WHERE "projectId" = $1 AND "entityValue" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(SETUP_TEST_SOURCE_IP)
    .fetch_one(&pool)
    .await?;
    assert_eq!(risk_count, 0);

    // Verify ONLY the inside-OneUptime playbook was started on the setup test case.
    let service = state.hooked_service.clone().ok_or("no service")?;
    let deps = ExecutorDeps::new(pool.clone(), service, Arc::new(LocalCacheBackend::new(16)));
    run_follow_ups(&deps, None).await?;
    let launched_pbs: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "securityPlaybookId" FROM "SecurityPlaybookRun"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(case_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(launched_pbs, vec![inside_pb]);

    // Status now reports the 12 events and 1 open case.
    let status = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/status",
        json!({}),
    )
    .await?;
    assert_eq!(status.status, StatusCode::OK);
    let status_json = status.json()?;
    assert_eq!(
        status_json["eventsLast24Hours"],
        json!(SETUP_TEST_EVENT_COUNT)
    );
    assert!(status_json["lastEventAt"].is_string());
    assert_eq!(status_json["openCases"], json!(1));

    // Running setup test a second time reuses the rule and joins the same open case.
    let run2 = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/test",
        json!({}),
    )
    .await?;
    let run2_json = run2.json()?;
    assert_eq!(run2.status, StatusCode::OK, "body: {run2_json}");
    assert_eq!(run2_json["ruleAdded"], json!(false));
    assert_eq!(run2_json["caseId"], json!(case_id.to_string()));

    Ok(())
}
