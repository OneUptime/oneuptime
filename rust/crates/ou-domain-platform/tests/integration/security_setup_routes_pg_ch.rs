//! Live PostgreSQL + ClickHouse integration tests for the three Security Events setup routes:
//! - `POST /api/security-case/setup/status`
//! - `POST /api/security-case/setup/turn-on-recommended`
//! - `POST /api/security-case/setup/test`

use crate::common;
use crate::common::stored_jobs::StoredJobs;
use crate::common::{member_headers, send_json, HttpResponse, TestResult};
use crate::detection_rules_pg_ch::{
    fresh_clickhouse, hooked_service, save_rule, seed_project, sign_in_event, store_events,
    FAILED_SIGN_IN_SIGMA,
};
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_rule_library::SETUP_TEST_DETECTION_RULE_ID;
use ou_domain_platform::security_setup::{
    SETUP_TEST_EVENT_COUNT, SETUP_TEST_HOST, SETUP_TEST_PRODUCT_NAME, SETUP_TEST_SOURCE_IP,
    SETUP_TEST_USER,
};
use ou_domain_platform::security_signals::security_case_grouping_key;
use ou_domain_platform::state::*;
use ou_domain_platform::testing::follow_ups::run_follow_ups;
use ou_security_rules::real_time::{self, REAL_TIME_JOB};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration as StdDuration;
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

/// A real sign-in fails from this address while the tests below run.
const REAL_ADDRESS: &str = "198.51.100.9";

/// Rules that failed sign-ins match, each as another kind of rule reads them: every one, three of
/// one account, three of anybody, and a correlation of three.
async fn save_rules_of_failed_sign_ins(pool: &PgPool, project: Uuid) -> TestResult<[Uuid; 4]> {
    let correlation = format!(
        "title: Many failures\ncorrelation:\n  type: event_count\n  rules: [failed]\n  group-by: principalUser\n  timespan: 10m\n  condition: {{gte: 3}}\n---\nname: failed\n{}",
        FAILED_SIGN_IN_SIGMA.trim_start()
    );
    let save = |name: &'static str, yaml: String, threshold: i32, group: Option<&'static str>| async move {
        let rule = save_rule(
            pool,
            project,
            name,
            &yaml,
            threshold,
            None,
            Some(true),
            None,
        )
        .await?;
        sqlx::query(r#"UPDATE "DetectionRule" SET "groupByField" = $2 WHERE "_id" = $1"#)
            .bind(rule)
            .bind(group)
            .execute(pool)
            .await?;
        Ok::<Uuid, Box<dyn std::error::Error + Send + Sync>>(rule)
    };
    let each = FAILED_SIGN_IN_SIGMA.to_string();
    Ok([
        save("Failed sign-in", each.clone(), 1, Some("principalIp")).await?,
        save("One account", each.clone(), 3, Some("principalUser")).await?,
        save("Anybody", each, 3, None).await?,
        save("Many failures", correlation, 1, None).await?,
    ])
}

/// Sends a test attack: the case it opened or joined.
async fn send_test_attack(state: &Arc<PlatformDomainState>, project: Uuid) -> TestResult<Uuid> {
    let path = "/api/security-case/setup/test";
    let sent = post_as(state, project, "ProjectOwner", path, json!({})).await?;
    let sent = sent.json()?;
    let case = sent["caseId"].as_str().ok_or_else(|| format!("{sent}"))?;
    Ok(Uuid::parse_str(case)?)
}

/// What a query about a project answers, sorted here.
async fn texts_of(pool: &PgPool, sql: &'static str, project: Uuid) -> TestResult<Vec<String>> {
    let mut texts: Vec<String> = sqlx::query_scalar(sql)
        .bind(project)
        .fetch_all(pool)
        .await?;
    texts.sort();
    Ok(texts)
}

/// The messages of the project's events that `condition` holds for.
async fn messages_of(
    ch: &ClickHouseClient,
    project: Uuid,
    condition: &str,
) -> TestResult<Vec<String>> {
    let read = Statement::from_sql(format!(
        "SELECT message FROM {}.SecurityEventItemV1 WHERE projectId = '{project}' AND {condition}",
        ch.database()
    ));
    let rows = ch
        .query_statement_json_values(&read, &QuerySettings::interactive())
        .await?;
    let message = |row: &Value| row["message"].as_str().unwrap_or_default().to_string();
    Ok(rows.iter().map(message).collect())
}

/// The rules of a project run on after a test attack, and what they find is the one real sign-in
/// that failed meanwhile, whether the test's case is still open or was closed as a test.
#[tokio::test]
async fn a_test_attack_stays_its_one_case_whenever_the_rules_run_after_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let state = build_state(&pool, Some(ch.clone()), false)?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let deps =
        ExecutorDeps::new(pool.clone(), hooked_service(&pool)?, cache).with_clickhouse(ch.clone());
    for is_closed in [false, true] {
        let project = seed_project(&pool).await?.project_id;
        let [each, _, anybody, correlation] = save_rules_of_failed_sign_ins(&pool, project).await?;
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybook" (
                   "_id", "version", "projectId", "name", "isEnabled", "trigger", "steps",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (gen_random_uuid(), 1, $1, 'Write a note', TRUE, 'Case Opened', $2,
                         'System', NOW(), NOW())"#,
        )
        .bind(project)
        .bind(json!([{ "id": "s1", "action": "Add Case Note", "config": { "note": "hi" } }]))
        .execute(&pool)
        .await?;
        // The second test joins the first one's case.
        let case = send_test_attack(&state, project).await?;
        assert_eq!(send_test_attack(&state, project).await?, case);
        if is_closed {
            sqlx::query(
                r#"UPDATE "SecurityCase" SET "securityCaseStatusId" = (
                       SELECT "_id" FROM "SecurityCaseStatus"
                       WHERE "projectId" = $2 AND "isClosedStatus" = true
                   ) WHERE "_id" = $1"#,
            )
            .bind(case)
            .bind(project)
            .execute(&pool)
            .await?;
        }
        let now = Utc::now();
        let failed = now - Duration::seconds(10);
        let real = sign_in_event(project, "ana", REAL_ADDRESS, failed, now);
        store_events(&ch, &[real]).await?;

        for minutes in [3, 9, 45] {
            let at = now + Duration::minutes(minutes);
            let budget = StdDuration::from_secs(120);
            let run = evaluate_due_detection_rules(&deps, at, budget).await?;
            assert_eq!(run.rules_failed, 0, "{is_closed} {minutes}: {run:?}");
        }

        let found = format!("[Detection] Failed sign-in — {REAL_ADDRESS}");
        let alerts = r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1"#;
        assert_eq!(
            texts_of(&pool, alerts, project).await?,
            std::slice::from_ref(&found)
        );
        let incidents = r#"SELECT "title" FROM "Incident" WHERE "projectId" = $1"#;
        assert_eq!(texts_of(&pool, incidents, project).await?, [found]);
        let cases = r#"SELECT "groupingKey" FROM "SecurityCase" WHERE "projectId" = $1"#;
        let mut expected = [REAL_ADDRESS, SETUP_TEST_SOURCE_IP]
            .map(|address| security_case_grouping_key(Some(address), ""));
        expected.sort();
        assert_eq!(texts_of(&pool, cases, project).await?, expected);
        // The playbook ran once on each of the two.
        run_follow_ups(&deps, None).await?;
        let playbook_runs = r#"SELECT c."groupingKey" FROM "SecurityPlaybookRun" r
            JOIN "SecurityCase" c ON c."_id" = r."securityCaseId" WHERE r."projectId" = $1"#;
        assert_eq!(texts_of(&pool, playbook_runs, project).await?, expected);
        let risks = r#"SELECT "entityValue" FROM "SecurityEntityRisk" WHERE "projectId" = $1"#;
        let risks = texts_of(&pool, risks, project).await?;
        for of_the_test in [SETUP_TEST_SOURCE_IP, SETUP_TEST_USER, SETUP_TEST_HOST] {
            assert!(!risks.iter().any(|risk| risk == of_the_test), "{risks:?}");
        }
        assert!(risks.iter().any(|risk| risk == REAL_ADDRESS), "{risks:?}");
        let findings = messages_of(&ch, project, "classUid = 2004").await?;
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].contains(REAL_ADDRESS), "{findings:?}");
        // The Events page still has them all.
        let of_the_tests = format!("productName = '{SETUP_TEST_PRODUCT_NAME}'");
        let kept = messages_of(&ch, project, &of_the_tests).await?;
        assert_eq!(kept.len(), 2 * SETUP_TEST_EVENT_COUNT);

        // **Run on Past Events** says of each rule what its runs found.
        for (rule, matched, fired) in [
            (each, json!(1), 1),
            (anybody, json!(1), 0),
            (correlation, Value::Null, 0),
        ] {
            let path = "/api/detection-rule/retrohunt";
            let asked = json!({ "detectionRuleId": rule, "periodInHours": 24 });
            let past = post_as(&state, project, "ProjectOwner", path, asked).await?;
            let past = past.json()?;
            assert_eq!(past["matchedEventCount"], matched, "{past}");
            assert_eq!(past["firedCount"], fired, "{past}");
        }
    }
    Ok(())
}

/// A rule in real time that counts a window is asked by a real event, and counts it alone.
#[tokio::test]
async fn a_rule_in_real_time_counts_no_test_attack_in_its_window() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let state = build_state(&pool, Some(ch.clone()), false)?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let deps =
        ExecutorDeps::new(pool.clone(), hooked_service(&pool)?, cache).with_clickhouse(ch.clone());
    let worker = StoredJobs::new(&deps).await?;
    let project = seed_project(&pool).await?.project_id;
    let [each, one_account, anybody, _] = save_rules_of_failed_sign_ins(&pool, project).await?;
    sqlx::query(r#"UPDATE "DetectionRule" SET "isRealTime" = true WHERE "_id" = ANY($1)"#)
        .bind(vec![each, one_account, anybody])
        .execute(&pool)
        .await?;
    send_test_attack(&state, project).await?;

    let now = Utc::now();
    let write = [sign_in_event(project, "ana", REAL_ADDRESS, now, now)];
    store_events(&ch, &write).await?;
    real_time::screen(&pool, project, &write).await?;
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(
        !ends.is_empty() && ends.iter().all(Result::is_ok),
        "{ends:?}"
    );
    let alerts = r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1"#;
    assert_eq!(
        texts_of(&pool, alerts, project).await?,
        [format!("[Detection] Failed sign-in — {REAL_ADDRESS}")]
    );
    Ok(())
}
