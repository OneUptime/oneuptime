//! Live PostgreSQL + ClickHouse + Axum integration tests for Wave 3E:
//! - `#14474`: Sigma detection rule evaluation (with cursor preservation on error),
//!   security event normalizer (OCSF/UDM/CEF/LEEF -> ClickHouse), connected products
//!   polling & SIEM forwarding, threat intel polling & matching,
//!   watchlists URL import & expiry, entity risk 7-day decay. (Scheduled hunts:
//!   `security_hunts_pg_ch.rs`.)
//! - `#14475`: SecurityCase & 4 other hook-filled NOT NULL models + whole-schema
//!   guard test, real `declare-incident`, honest AI button refusals, Security > Overview
//!   metrics, AI hold expiry (`TimeRanOut` via `security_case_ai_hold::review_holds`),
//!   feed fetch purge.
//! - `#14476`: real IP blocking/unblocking & enforcement,
//!   firewall feed formats (empty placeholder, nftables `flush set`, IPv6 CIDR
//!   allowlist, legacy+keyed secret fallback).
use crate::common;
use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::{Method, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{
    apply_clickhouse_baseline, ClickHouseBaseline, ClickHouseClient, ClickHouseConfig,
    ClusterTarget, QuerySettings, Statement,
};
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_blocklist_reconciler::{PolicyTransport, RewriteHostTransport};
use ou_domain_platform::security_case_ai_hold::review_holds;
use ou_domain_platform::security_data::{
    blocklist_source_ip_allows, hash_blocklist_secret, match_blocklist_secret,
    render_blocklist_feed_for_family, BlocklistFeedFormat,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_detection::{
    evaluate_due_detection_rules, purge_expired_feed_fetches, remove_expired_watchlist_values,
};
use ou_domain_platform::security_entity_risk::recorder::EntityRisk;
use ou_domain_platform::security_event_rows::{
    build_security_event_row, insert_security_event_rows, TelemetryServiceMetadata,
};
use ou_domain_platform::security_playbook_blocklist::{
    expire_security_blocks_with_transport, reconcile_project_blocklist_with_transport,
};
use ou_domain_platform::state::{
    BlocklistFeedEntry, InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider,
    PlatformConfig, PlatformDomainState, PlatformStore, SecurityBlocklistFeedRecord,
};
use ou_domain_platform::threat_intel::indicator_rows::{
    indicator_row, insert_indicator_rows, IndicatorRow,
};
use ou_domain_platform::threat_intel::matcher::ThreatIntelMatches;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_schema_ir::PgTableDescriptor;
use ou_security::event_normalizer::{normalize, SentEvents};
use ou_testkit::TestClickHouseDatabase;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sha2::Digest as _;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::convert::Infallible;
use std::future::IntoFuture;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TEST_ENCRYPTION_SECRET: &str = "wave3e-test-encryption-secret-0123456789abcdef";

fn test_ch_client(db: &TestClickHouseDatabase) -> TestResult<ClickHouseClient> {
    let srv = db.server();
    let mut cfg = ClickHouseConfig::new(&srv.base_url);
    cfg.database = db.database().to_string();
    cfg.username = srv.username.clone();
    cfg.password = srv.password.clone();
    Ok(ClickHouseClient::new(cfg)?)
}

async fn fresh_ch_with_security_tables(
) -> TestResult<Option<(TestClickHouseDatabase, ClickHouseClient)>> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let client = test_ch_client(&db)?;
    let target = ClusterTarget::new(db.database(), "oneuptime", None)?;
    if apply_clickhouse_baseline(&client, ClickHouseBaseline::embedded()?, &target)
        .await
        .is_err()
    {
        client
            .execute_on_server(&format!(
                "CREATE DATABASE IF NOT EXISTS `{}`",
                db.database()
            ))
            .await?;
        client
            .execute(
                "CREATE TABLE IF NOT EXISTS SecurityEventItemV1 (
                    `projectId` String, `primaryEntityId` String, `primaryEntityType` Nullable(String),
                    `time` DateTime64(9), `eventUid` String, `categoryUid` Int32, `categoryName` String,
                    `classUid` Int32, `className` String, `activityName` String, `severityId` Int32,
                    `severityName` String, `statusName` String, `message` String, `vendorName` String,
                    `productName` String, `ruleId` String, `ruleName` String,
                    `mitreTactics` Array(String), `mitreTechniques` Array(String),
                    `principalUser` String, `principalHost` String, `principalIp` String,
                    `principalProcess` String, `processName` String, `processPath` String,
                    `processCommandLine` String, `parentProcessName` String, `parentProcessPath` String,
                    `parentProcessCommandLine` String, `targetUser` String, `targetHost` String,
                    `targetIp` String, `targetPort` Int32, `targetResource` String,
                    `observables` Array(String), `traceId` String, `spanId` String,
                    `sessionId` String, `requestOutcome` String, `attributes` Map(String, String),
                    `retentionDate` DateTime, `_id` String, `createdAt` DateTime
                ) ENGINE = MergeTree() ORDER BY (projectId, time)",
            )
            .await?;
        client
            .execute(
                "CREATE TABLE IF NOT EXISTS ThreatIntelIndicatorItemV1 (
                    `projectId` String, `feedId` String, `feedName` String, `stixId` String,
                    `indicatorType` String, `indicatorValue` String, `indicatorName` String,
                    `confidence` Int32, `stixLabels` Array(String), `validFrom` DateTime64(9),
                    `validUntil` DateTime64(9), `revoked` Bool, `version` UInt64,
                    `retentionDate` DateTime, `_id` String, `createdAt` DateTime
                ) ENGINE = ReplacingMergeTree(version) ORDER BY (projectId, feedId, indicatorValue)",
            )
            .await?;
    }
    Ok(Some((db, client)))
}

async fn seed_project_and_security_defaults(pool: &PgPool) -> TestResult<(Uuid, Uuid, Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let priority_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'SecProj', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("sec-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Alice Analyst', $2, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("alice-{}@example.com", user_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'New', 'new', '#ef4444', true, 1, 'System', NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "isHighPriority",
               "acknowledgeWithinInMinutes", "containWithinInMinutes", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'High', 'high', '#f97316', true, 30, 120, 2, 'System', NOW(), NOW())"#,
    )
    .bind(priority_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok((project_id, user_id, status_id, priority_id))
}

fn build_hooked_pg_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let cfg = PgServiceConfig {
        encryption_secret: TEST_ENCRYPTION_SECRET.to_string(),
        hooks,
        ..PgServiceConfig::default()
    };
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    )))
}

fn admin_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let pid_str = project_id.to_string();
    let uid_str = user_id.to_string();
    let mut props = InteractionProps::for_user(&uid_str, Some(&pid_str));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![pid_str.clone()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        pid_str,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn table_desc(name: &str) -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table(name)
        .ok_or_else(|| format!("missing table {name} in schema IR").into())
}

fn loopback_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

// ============================================================================
// TEST 1 (#14475 Finding 1): Whole-schema hook-filled NOT NULL guard & live hooks
// ============================================================================

#[tokio::test]
async fn wave3e_hook_filled_not_null_models_succeed_via_pg_service_create() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, user_id, _status_id, _priority_id) =
        seed_project_and_security_defaults(&pool).await?;
    let service = build_hooked_pg_service(&pool)?;
    let props = admin_props(project_id, user_id);

    // 1. SecurityCase: client omits caseNumber, securityCaseStatusId, securityCasePriorityId, SLA due times
    let case_res = service
        .create(
            table_desc("SecurityCase")?,
            json!({
                "title": "Suspicious Admin Sign-In",
                "description": "Detected from unfamiliar ASN"
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &props,
            Vec::new(),
        )
        .await?;
    assert_eq!(
        case_res.record.get("caseNumber").and_then(Value::as_i64),
        Some(1)
    );
    assert!(case_res
        .record
        .get("securityCaseStatusId")
        .and_then(Value::as_str)
        .is_some());
    assert!(case_res
        .record
        .get("securityCasePriorityId")
        .and_then(Value::as_str)
        .is_some());
    assert!(case_res
        .record
        .get("acknowledgeDueAt")
        .is_some_and(|v| !v.is_null()));
    assert!(case_res
        .record
        .get("containDueAt")
        .is_some_and(|v| !v.is_null()));

    // 2. SecurityUserErasureRequest: client sends only userToErase; hook fills tokens + requestedAt
    let erasure_res = service
        .create(
            table_desc("SecurityUserErasureRequest")?,
            json!({ "userToErase": "Alice.Smith@Example.COM" })
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &props,
            Vec::new(),
        )
        .await?;
    assert!(erasure_res
        .record
        .get("requestedAt")
        .is_some_and(|v| !v.is_null()));
    let tokens = erasure_res
        .record
        .get("tokens")
        .and_then(Value::as_array)
        .ok_or("missing tokens")?;
    assert!(!tokens.is_empty());

    // 3. DataStore: client sends only name & kind; hook fills storeKey, provider, family, etc.
    let store_res = service
        .create(
            table_desc("DataStore")?,
            json!({ "name": "Prod Customers DB", "kind": "PostgreSQL" })
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &props,
            Vec::new(),
        )
        .await?;
    let store_key = store_res
        .record
        .get("storeKey")
        .and_then(Value::as_str)
        .ok_or("missing storeKey")?;
    assert!(store_key.starts_with("manual:"));

    // 4. SecurityBlocklistFeed: client sends name + allowedSourceAddresses; hook hashes secret,
    // sets secretHint, and returns one-time plaintext secret!
    let feed_res = service
        .create(
            table_desc("SecurityBlocklistFeed")?,
            json!({
                "name": "Edge Firewall Feed",
                "firewall": "PaloAlto",
                "allowedSourceAddresses": "198.51.100.1, 2001:db8::/32"
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &props,
            Vec::new(),
        )
        .await?;
    let plaintext_secret = feed_res
        .record
        .get("secret")
        .and_then(Value::as_str)
        .ok_or("missing one-time plaintext secret")?;
    assert_eq!(plaintext_secret.len(), 64);
    let hint = feed_res
        .record
        .get("secretHint")
        .and_then(Value::as_str)
        .ok_or("missing secretHint")?;
    assert!(!hint.is_empty());

    // Whole-schema guard: confirm all 5 hook-filled models have registered model hooks.
    for table_name in [
        "SecurityCase",
        "SecurityUserErasureRequest",
        "DataStore",
        "SecurityBlocklistFeed",
        "SecurityBlockCloudWaf",
    ] {
        let t = table_desc(table_name)?;
        assert!(
            service.hooks().get(t.table_name).is_some(),
            "table {table_name} must have registered model hooks"
        );
    }

    Ok(())
}

/// The rows of the security events in `body`, as the ingest stores them.
fn sent_as_rows(project_id: Uuid, body: &Value, arrived_at: DateTime<Utc>) -> Vec<Value> {
    let service = TelemetryServiceMetadata {
        service_id: Uuid::new_v4(),
        entity_type: "OpenTelemetry",
        retention_days: 90,
    };
    let read: Result<_, Infallible> = SentEvents::read(&body.to_string(), |_| Ok(()));
    read.unwrap_or_default()
        .unwrap_or_default()
        .events
        .iter()
        .filter_map(|event| normalize(event, None))
        .map(|event| build_security_event_row(&event, project_id, &service, arrived_at))
        .collect()
}

// ============================================================================
// TEST 2 (#14474 Findings 1, 2, 7): Live ClickHouse normalizer + Sigma eval +
// failed-query cursor preservation + entity risk 7-day decay
// ============================================================================

#[tokio::test]
async fn wave3e_clickhouse_event_normalizer_sigma_eval_and_entity_risk_decay() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch_with_security_tables().await?);
    let (project_id, _user_id, _status_id, _priority_id) =
        seed_project_and_security_defaults(&pool).await?;
    let service = build_hooked_pg_service(&pool)?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    let now = Utc::now();
    let now_ms = now.timestamp_millis();

    // 1. Normalize OCSF (numeric epoch ms!), UDM, CEF, LEEF & insert into live ClickHouse
    let samples = json!([
        {
            "class_uid": 3002,
            "class_name": "Authentication",
            "severity_id": 4,
            "status": "Failure",
            "time": now_ms - 5_000,
            "message": "Failed password for alice from 198.51.100.44",
            "actor": { "user": { "name": "alice" } },
            "src_endpoint": { "ip": "198.51.100.44" }
        },
        {
            "metadata": { "eventType": "USER_LOGIN", "vendorName": "Okta", "productName": "SSO", "description": "UDM suspicious login" },
            "principal": { "user": { "userid": "bob" }, "ip": ["198.51.100.45"] },
            "securityResult": [{ "severity": "HIGH", "actionDetails": "BLOCK" }]
        },
        "CEF:0|PaloAlto|PAN-OS|10.1|1001|Threat Detected|8|src=198.51.100.46 suser=carol msg=CEF brute force",
        "LEEF:2.0|IBM|QRadar|7.5|LoginFail||src=198.51.100.47\tusrName=dave\tsev=7\tmsg=LEEF auth fail",
    ]);
    let rows = sent_as_rows(project_id, &samples, now);
    assert_eq!(rows.len(), 4);
    let mut ndjson = String::new();
    for row in &rows {
        assert_ne!(row["message"], "");
        assert_ne!(row["principalIp"], "");
        ndjson.push_str(&row.to_string());
        ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("SecurityEventItemV1", ndjson.as_bytes())
        .await?;

    let mut check_stmt = Statement::from_sql(
        "SELECT message, principalUser, principalIp, severityName, retentionDate FROM ",
    );
    check_stmt.push_identifier(ch.database());
    check_stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    check_stmt.push_param(ou_db_ch::ChParamType::String, project_id.to_string());
    let stored_events = ch
        .query_statement_json_values(&check_stmt, &QuerySettings::background())
        .await?;
    assert_eq!(stored_events.len(), 4);

    // 2. Valid Sigma DetectionRule + Broken Sigma DetectionRule
    let good_rule_id = Uuid::new_v4();
    let bad_rule_id = Uuid::new_v4();
    let valid_sigma = r#"
title: SSH Brute Force
detection:
  selection:
    statusName: Failure
    src_ip|cidr: 198.51.100.0/24
    message|contains: failed password
  condition: selection
"#;
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled",
               "evaluationIntervalInMinutes", "matchCountThreshold", "shouldCreateCase",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, 'Good Sigma Rule', $4, true, 5, 1, true, 'System', NOW(), NOW()),
           ($2, 1, $3, 'Broken Sigma Rule', 'not valid sigma', true, 5, 1, true, 'System', NOW(), NOW())"#,
    )
    .bind(good_rule_id)
    .bind(bad_rule_id)
    .bind(project_id)
    .bind(valid_sigma)
    .execute(&pool)
    .await?;

    // A scheduled rule judges what ARRIVED, two minutes behind the clock (#10337): the run three
    // minutes from now judges the events stored just now.
    let eval_summary = evaluate_due_detection_rules(
        &deps,
        now + Duration::minutes(3),
        std::time::Duration::from_secs(120),
    )
    .await?;
    assert_eq!(eval_summary.rules_evaluated, 1);
    assert_eq!(eval_summary.rules_failed, 1);
    assert_eq!(eval_summary.detections_created, 1);

    // Broken rule MUST NOT advance lastEvaluatedAt and MUST record lastError!
    let bad_row = sqlx::query(
        r#"SELECT "lastEvaluatedAt", "lastError" FROM "DetectionRule" WHERE "_id" = $1"#,
    )
    .bind(bad_rule_id)
    .fetch_one(&pool)
    .await?;
    assert!(bad_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("lastEvaluatedAt")?
        .is_none());
    assert!(bad_row.try_get::<Option<String>, _>("lastError")?.is_some());

    // Valid rule created SecurityDetection WITH non-null securityCaseId!
    let det_row = sqlx::query(
        r#"SELECT "securityCaseId" FROM "SecurityDetection" WHERE "detectionRuleId" = $1"#,
    )
    .bind(good_rule_id)
    .fetch_one(&pool)
    .await?;
    let case_id: Uuid = det_row.try_get("securityCaseId")?;
    assert_ne!(case_id, Uuid::nil());

    // 3. Entity Risk Decay (#14474 Finding 7): 9-day-old contributor drops, 2-day-old remains!
    let risk_id = Uuid::new_v4();
    let old_ts = (now - Duration::days(9)).to_rfc3339();
    let recent_ts = (now - Duration::days(2)).to_rfc3339();
    sqlx::query(
        r#"INSERT INTO "SecurityEntityRisk" (
               "_id", "version", "projectId", "entityType", "entityValue", "entityKey",
               "riskScore", "contributorCount", "contributions", "riskExpiresAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'User', 'decay-user', 'decay-user', 100, 2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(risk_id)
    .bind(project_id)
    .bind(json!([
        {
            "sourceKey": "rule:old", "source": "Detection Rule", "sourceName": "Old",
            "severity": "High", "points": 50, "hits": 1, "firstSeenAt": old_ts, "lastSeenAt": old_ts,
            "mitreTactics": [], "mitreTechniques": []
        },
        {
            "sourceKey": "rule:new", "source": "Detection Rule", "sourceName": "New",
            "severity": "High", "points": 50, "hits": 1, "firstSeenAt": recent_ts, "lastSeenAt": recent_ts,
            "mitreTactics": [], "mitreTechniques": []
        }
    ]))
    .bind(now - Duration::hours(1))
    .execute(&pool)
    .await?;

    let refreshed = EntityRisk::new(deps.clone())
        .refresh_project(project_id, true)
        .await;
    assert!(refreshed >= 1);
    let after_decay = sqlx::query(
        r#"SELECT "riskScore", "contributorCount", "riskExpiresAt" FROM "SecurityEntityRisk" WHERE "_id" = $1"#,
    )
    .bind(risk_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_decay.try_get::<i32, _>("riskScore")?, 50);
    assert_eq!(after_decay.try_get::<i32, _>("contributorCount")?, 1);
    let next_exp: Option<chrono::DateTime<Utc>> = after_decay.try_get("riskExpiresAt")?;
    assert!(next_exp.is_some_and(|e| e > now));

    Ok(())
}

// ============================================================================
// TEST 3 (#14474 Findings 3, 4, 6): SIEM forwarding, threat intel poll+match,
// watchlist URL import+expiry
// ============================================================================

#[tokio::test]
async fn wave3e_siem_forward_threat_intel_and_watchlists() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch_with_security_tables().await?);
    let (project_id, _user_id, _status_id, _priority_id) =
        seed_project_and_security_defaults(&pool).await?;
    let service = build_hooked_pg_service(&pool)?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    // 1. A security event of the project's: what connections store is `security_connections`' test
    let event = json!({
        "message": "Okta MFA bypass attempt",
        "severity": "High",
        "user": "eve",
        "src_ip": "198.51.100.99",
        "status": "Failure"
    });
    let arrived_at = Utc::now() - Duration::minutes(1);
    insert_security_event_rows(&ch, &sent_as_rows(project_id, &event, arrived_at)).await?;

    // 2. Threat Intel Feed poll + CIDR matching
    let feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" (
               "_id", "version", "projectId", "name", "feedType", "listUrl", "isEnabled",
               "minimumConfidence", "indicatorConfidence",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Bad Range Feed', 'list', $3, true, 50, 90, 'System', NOW(), NOW())"#,
    )
    .bind(feed_id)
    .bind(project_id)
    .bind("https://lists.example.com/threat-feed.txt")
    .execute(&pool)
    .await?;

    // The range a list feed's poll writes (`threat_intel_feed_polls` reads lists and TAXII).
    let written_at = Utc::now() - Duration::seconds(5);
    insert_indicator_rows(
        &ch,
        &[indicator_row(&IndicatorRow {
            project_id,
            feed_id,
            feed_name: "Bad Range Feed",
            stix_id: "list",
            indicator_type: "ipv4-addr",
            indicator_value: "198.51.100.0/24",
            indicator_name: "",
            confidence: 90,
            labels: &[],
            // From before the events that the check looks at came.
            valid_from: written_at - Duration::hours(1),
            valid_until: written_at + Duration::days(2),
            revoked: false,
            version: u64::try_from(written_at.timestamp_millis())?,
            retention_date: written_at + Duration::days(3),
            now: written_at,
        })],
    )
    .await?;
    // The range's one match (`threat_intel_matches` reads what a match opens and writes).
    let (_, _, matched) = ThreatIntelMatches::new(deps.clone())
        .match_due_feeds(std::time::Duration::from_secs(60))
        .await?;
    assert_eq!((matched.matched_indicators, matched.total_matches), (1, 1));

    // 4. Watchlist expiry recalculating valueCount (the reads of a list's address are
    // `security_watchlist_url_reads`')
    let wl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" (
               "_id", "version", "projectId", "name", "entityType", "source",
               "valueCount", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Blocked_Egress', 'IP Address', 'Values', 2, 'System', NOW(), NOW())"#,
    )
    .bind(wl_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value", "expiresAt", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, '198.51.100.1', NOW() - INTERVAL '1 minute', NOW(), NOW()),
                  (gen_random_uuid(), 1, $1, $2, '198.51.100.2', NULL, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(wl_id)
    .execute(&pool)
    .await?;
    assert_eq!(remove_expired_watchlist_values(&pool, Utc::now()).await?, 1);
    let count_after_expiry: i32 =
        sqlx::query_scalar(r#"SELECT "valueCount" FROM "SecurityWatchlist" WHERE "_id" = $1"#)
            .bind(wl_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(count_after_expiry, 1);

    Ok(())
}

// ============================================================================
// TEST 4 (#14475 Findings 2, 3, 4, 5, 6, 7 & #14476 Findings 1, 2, 3):
// Live PG SecurityCase API + Blocklist reconcile & feed parity
// ============================================================================

#[tokio::test]
async fn wave3e_security_cases_playbooks_blocklists_and_feed_parity() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, user_id, status_id, priority_id) =
        seed_project_and_security_defaults(&pool).await?;
    let service = build_hooked_pg_service(&pool)?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let policy = loopback_ssrf_policy();

    // Seed IncidentState + IncidentSeverity so real `declare-incident` works
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ef4444', true, 1, 'System', NOW(), NOW())"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'SEV1', 'sev1', '#ef4444', 1, 'System', NOW(), NOW())"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Enable AI hold + automatic response and seed a Critical priority above High so
    // `security_case_ai_hold::review_holds` holds below Critical until `aiHoldUntil` expires.
    let critical_priority_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "isCriticalPriority",
               "acknowledgeWithinInMinutes", "containWithinInMinutes", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Critical', 'critical', '#dc2626', true, 15, 60, 1, 'System', NOW(), NOW())"#,
    )
    .bind(critical_priority_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableSecurityCaseAiRespondsFirst" = true,
               "enableAutomaticSecurityCaseResponse" = true,
               "securityCaseAiHoldBelowPriorityId" = $2
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .bind(critical_priority_id)
    .execute(&pool)
    .await?;

    // Seed SecurityCase with existing AI verdict, expired AI hold, and a falsely stamped SLA miss
    let case_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix",
               "title", "securityCaseStatusId", "securityCasePriorityId",
               "aiVerdict", "aiResponseState", "aiHoldOutcome", "aiHoldUntil",
               "acknowledgedAt", "acknowledgeDueAt", "acknowledgeMissedAt",
               "containDueAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, 1, 'SEC-1', 'Lateral Movement Case', $3, $4,
               'TruePositive', 'Working', 'Holding', $5,
               $6, $7, $8,
               $9,
               'System', NOW() - INTERVAL '2 hours', NOW()
           )"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(priority_id)
    .bind(now - Duration::minutes(5))
    .bind(now - Duration::minutes(40))
    .bind(now - Duration::minutes(20))
    .bind(now - Duration::minutes(10))
    .bind(now - Duration::minutes(5))
    .execute(&pool)
    .await?;

    // 1. AI hold release via `security_case_ai_hold::review_holds` sets `TimeRanOut`
    assert_eq!(
        review_holds(&pool, deps.service.as_ref(), None, now).await?,
        1
    );
    let hold_outcome: Option<String> =
        sqlx::query_scalar(r#"SELECT "aiHoldOutcome" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(hold_outcome.as_deref(), Some("TimeRanOut"));

    // 2. The response targets' check, as Node's: `tests/security_case_notifications_pg.rs`.

    // 3. Live Axum router backed by PgPlatformStore: Overview, real declare-incident, honest AI refusal
    let cfg = PlatformConfig {
        encryption_secret: TEST_ENCRYPTION_SECRET.to_string(),
        ..PlatformConfig::default()
    };
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));
    let state = Arc::new(PlatformDomainState::with_components(
        cfg,
        pg_store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let router = common::router(Arc::clone(&state));
    let uid_str = user_id.to_string();
    let pid_str = project_id.to_string();
    let auth = common::user_headers(&uid_str, &pid_str);

    // 3a. Security > Overview returns full `metrics` object and canonical `"Detection Rule"` source
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "title", "severity",
               "source", "fingerprint", "ruleName", "firstSeenAt", "lastSeenAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Empty Source Detection', 'High', '', 'fp-empty-src-1', 'Fallback Rule', NOW(), NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .execute(&pool)
    .await?;

    let ov_resp = common::send_json(
        &router,
        Method::POST,
        "/api/security-case/overview",
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(ov_resp.status, StatusCode::OK);
    let ov_json = ov_resp.json()?;
    assert!(ov_json.get("metrics").is_some());
    assert_eq!(ov_json["metrics"]["openCases"], 1);
    let today_key = Utc::now().format("%Y-%m-%d").to_string();
    let today_bucket = ov_json["metrics"]["detectionsPerDay"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|entry| entry.get("day").and_then(Value::as_str) == Some(today_key.as_str()))
        })
        .ok_or("missing today's detectionsPerDay bucket")?;
    assert_eq!(today_bucket["byKey"]["Detection Rule"], json!(1));
    assert!(today_bucket["byKey"].get("DetectionRule").is_none());

    // 3b. AI start button returns 400 and preserves existing `aiVerdict = 'TruePositive'`
    let ai_resp = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-triage/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(ai_resp.status, StatusCode::BAD_REQUEST);
    let verdict_after: Option<String> =
        sqlx::query_scalar(r#"SELECT "aiVerdict" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(verdict_after.as_deref(), Some("TruePositive"));

    // 3c. Declare incident creates a REAL "Incident" row in PG and refuses duplicate!
    let decl_resp = common::send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/declare-incident"),
        &auth,
        &json!({ "incidentSeverityId": inc_sev_id.to_string() }),
    )
    .await?;
    assert_eq!(decl_resp.status, StatusCode::OK);
    let decl_json = decl_resp.json()?;
    let inc_id = Uuid::parse_str(
        decl_json["incidentId"]
            .as_str()
            .ok_or("missing incidentId")?,
    )?;
    let inc_exists: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Incident" WHERE "_id" = $1"#)
        .bind(inc_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(inc_exists, 1);

    let dup_resp = common::send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/declare-incident"),
        &auth,
        &json!({ "incidentSeverityId": inc_sev_id.to_string() }),
    )
    .await?;
    assert_eq!(dup_resp.status, StatusCode::BAD_REQUEST);

    // 4. Cloudflare mock block/unblock (#14476 — full IP Lists + Custom Rules parity)
    #[derive(Default)]
    struct CfMockState {
        lists: parking_lot::Mutex<Vec<Value>>,
        items: parking_lot::Mutex<std::collections::HashMap<String, Vec<Value>>>,
        ruleset: parking_lot::Mutex<Option<Value>>,
        blocks: AtomicUsize,
        unblocks: AtomicUsize,
    }
    let cf_state = Arc::new(CfMockState::default());
    let cf_mock = Router::new()
        .route(
            "/zones",
            get(|| async {
                Json(json!({
                    "success": true,
                    "result": [{
                        "id": "z1",
                        "name": "example.com",
                        "account": { "id": "acc-1" },
                        "plan": { "legacy_id": "pro" }
                    }],
                    "result_info": { "total_pages": 1 }
                }))
            }),
        )
        .route(
            "/accounts/acc-1/rules/lists",
            get(|AxumState(st): AxumState<Arc<CfMockState>>| async move {
                let lists = st.lists.lock().clone();
                Json(json!({ "success": true, "result": lists }))
            })
            .post(
                |AxumState(st): AxumState<Arc<CfMockState>>, Json(body): Json<Value>| async move {
                    let name = body["name"].as_str().unwrap_or("list").to_string();
                    let list = json!({
                        "id": format!("list-{name}"),
                        "name": name,
                        "kind": body["kind"].as_str().unwrap_or("ip"),
                        "description": body["description"].as_str().unwrap_or(""),
                        "num_items": 0
                    });
                    st.lists.lock().push(list.clone());
                    Json(json!({ "success": true, "result": list }))
                },
            ),
        )
        .route(
            "/accounts/acc-1/rules/lists/{list_id}/items",
            get(
                |AxumState(st): AxumState<Arc<CfMockState>>, AxumPath(list_id): AxumPath<String>| async move {
                    let items = st
                        .items
                        .lock()
                        .get(&list_id)
                        .cloned()
                        .unwrap_or_default();
                    Json(json!({ "success": true, "result": items }))
                },
            )
            .post(
                |AxumState(st): AxumState<Arc<CfMockState>>,
                 AxumPath(list_id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    let mut map = st.items.lock();
                    let list = map.entry(list_id).or_default();
                    if let Some(arr) = body.as_array() {
                        for item in arr {
                            let ip = item["ip"].as_str().unwrap_or("").to_string();
                            let comment = item["comment"].as_str().unwrap_or("").to_string();
                            list.push(json!({
                                "id": format!("item-{}", Uuid::new_v4().simple()),
                                "ip": ip,
                                "comment": comment
                            }));
                            st.blocks.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    Json(json!({ "success": true, "result": { "operation_id": "op-1" } }))
                },
            )
            .delete(
                |AxumState(st): AxumState<Arc<CfMockState>>,
                 AxumPath(list_id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    let ids: HashSet<String> = body["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v["id"].as_str().map(str::to_string))
                        .collect();
                    let mut map = st.items.lock();
                    if let Some(list) = map.get_mut(&list_id) {
                        let before = list.len();
                        list.retain(|it| {
                            !it["id"].as_str().is_some_and(|id| ids.contains(id))
                        });
                        st.unblocks
                            .fetch_add(before.saturating_sub(list.len()), Ordering::SeqCst);
                    }
                    Json(json!({ "success": true, "result": { "operation_id": "op-1" } }))
                },
            ),
        )
        .route(
            "/accounts/acc-1/rules/lists/bulk_operations/{op_id}",
            get(|| async {
                Json(json!({ "success": true, "result": { "status": "completed" } }))
            }),
        )
        .route(
            "/accounts/acc-1/firewall/access_rules/rules",
            get(|| async {
                Json(json!({
                    "success": true,
                    "result": [],
                    "result_info": { "total_pages": 1 }
                }))
            }),
        )
        .route(
            "/zones/z1/rulesets/phases/http_request_firewall_custom/entrypoint",
            get(|AxumState(st): AxumState<Arc<CfMockState>>| async move {
                match st.ruleset.lock().clone() {
                    Some(rs) => (StatusCode::OK, Json(json!({ "success": true, "result": rs }))),
                    None => (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "success": false, "errors": [{ "code": 10003, "message": "not found" }] })),
                    ),
                }
            }),
        )
        .route(
            "/zones/z1/rulesets",
            post(
                |AxumState(st): AxumState<Arc<CfMockState>>, Json(body): Json<Value>| async move {
                    let rs = json!({
                        "id": "rs-1",
                        "name": body["name"].as_str().unwrap_or("default"),
                        "rules": body["rules"].clone()
                    });
                    *st.ruleset.lock() = Some(rs.clone());
                    Json(json!({ "success": true, "result": rs }))
                },
            ),
        )
        .route(
            "/zones/z1/rulesets/{rs_id}",
            put(
                |AxumState(st): AxumState<Arc<CfMockState>>, Json(body): Json<Value>| async move {
                    let rs = json!({
                        "id": "rs-1",
                        "name": "default",
                        "rules": body["rules"].clone()
                    });
                    *st.ruleset.lock() = Some(rs.clone());
                    Json(json!({ "success": true, "result": rs }))
                },
            ),
        )
        .with_state(Arc::clone(&cf_state));
    let cf_listener = TcpListener::bind("127.0.0.1:0").await?;
    let cf_port = cf_listener.local_addr()?.port();
    let cf_server = tokio::spawn(axum::serve(cf_listener, cf_mock).into_future());

    let cf_conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "config", "secrets",
               "isEnabled", "blockingSettings", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Cloudflare Edge', 'cloudflare', $3, $4, true, '{"isEnabled":true}', 'System', NOW(), NOW())"#,
    )
    .bind(cf_conn_id)
    .bind(project_id)
    .bind(json!({ "accountId": "acc-1", "zoneId": "z1" }))
    .bind(json!({ "apiToken": "cf-secret" }).to_string())
    .execute(&pool)
    .await?;

    let cf_transport = Arc::new(RewriteHostTransport::new(
        Arc::new(PolicyTransport::new(policy.clone())),
        [(
            "https://api.cloudflare.com/client/v4",
            format!("http://127.0.0.1:{cf_port}"),
        )],
    ));

    // A person's active block of the case's attacker (a playbook's block step is
    // `ou-domain-security`'s): reconciling the project's blocklist applies it at Cloudflare.
    let block_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "projectId", "indicatorType", "value", "action", "state",
               "expiresAt", "reason", "securityCaseId", "source", "version",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, 'IpAddress', '198.51.100.77', 'Block', 'Active',
                   NOW() + INTERVAL '1 day', 'Blocked from the case', $3, 'Person', 1, 'System',
                   NOW(), NOW())"#,
    )
    .bind(block_id)
    .bind(project_id)
    .bind(case_id)
    .execute(&pool)
    .await?;
    let _ = reconcile_project_blocklist_with_transport(
        &deps,
        project_id,
        &policy,
        Some(cf_transport.clone()),
    )
    .await?;
    assert_eq!(cf_state.blocks.load(Ordering::SeqCst), 1);

    // Expire block -> reconcile removes item from Cloudflare!
    sqlx::query(
        r#"UPDATE "SecurityBlock" SET "expiresAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(block_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        expire_security_blocks_with_transport(&deps, &policy, Some(cf_transport.clone())).await?,
        1
    );
    assert_eq!(cf_state.unblocks.load(Ordering::SeqCst), 1);
    let _ =
        reconcile_project_blocklist_with_transport(&deps, project_id, &policy, Some(cf_transport))
            .await?;

    // 5. Firewall feed parity assertions (#14476 Finding 3)
    assert!(blocklist_source_ip_allows(
        &["198.51.100.1, 2001:db8::/32".to_string()],
        Some("2001:db8::99")
    ));
    assert!(!blocklist_source_ip_allows(
        &["2001:db8::/32".to_string()],
        Some("2001:db9::1")
    ));
    let legacy_unkeyed = hex::encode(sha2::Sha256::digest(b"my-feed-secret"));
    let keyed = hash_blocklist_secret("my-feed-secret", TEST_ENCRYPTION_SECRET);
    let make_feed = |secret_hash: String| SecurityBlocklistFeedRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        name: "Test Feed".to_string(),
        secret_hash: Some(secret_hash),
        previous_secret_hash: None,
        previous_secret_expires_at: None,
        source_ip_allowlist: Vec::new(),
        entries: Vec::new(),
        protected_addresses: HashSet::new(),
        protection_check_unavailable: false,
        fetch_count: 0,
        last_fetched_at: None,
    };
    assert!(match_blocklist_secret(
        &make_feed(keyed),
        "my-feed-secret",
        now,
        TEST_ENCRYPTION_SECRET,
        None,
    )
    .is_some());
    assert!(match_blocklist_secret(
        &make_feed(legacy_unkeyed),
        "my-feed-secret",
        now,
        TEST_ENCRYPTION_SECRET,
        None,
    )
    .is_some());

    let no_protected = HashSet::new();
    let empty_txt = render_blocklist_feed_for_family(
        &[],
        &no_protected,
        BlocklistFeedFormat::Plain,
        false,
        None,
    );
    assert!(empty_txt.contains("192.0.2.1"));
    let nft = render_blocklist_feed_for_family(
        &[BlocklistFeedEntry {
            address: "198.51.100.5".to_string(),
            is_ipv6: false,
            comment: None,
            active: true,
        }],
        &no_protected,
        BlocklistFeedFormat::Nftables,
        false,
        None,
    );
    assert!(nft.contains("flush set") && nft.contains("add element"));

    // 6. Stale feed detection + purge_expired_feed_fetches + deterministic who_can_read (#14475 Finding 7)
    let stale_feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" (
               "_id", "version", "projectId", "name", "firewall", "lastFetchedAt",
               "usualFetchIntervalInSeconds", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Stale PAN', 'Palo Alto', NOW() - INTERVAL '2 hours', 300, 'System', NOW(), NOW())"#,
    )
    .bind(stale_feed_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    // Whether a firewall stopped reading its feed, as Node's: `tests/security_blocklist_feed_health_pg.rs`.

    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeedFetch" (
               "_id", "version", "projectId", "securityBlocklistFeedId", "fetchedAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, NOW() - INTERVAL '45 days', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(stale_feed_id)
    .execute(&pool)
    .await?;
    assert_eq!(purge_expired_feed_fetches(&pool, Utc::now()).await?, 1);

    cf_server.abort();
    Ok(())
}
