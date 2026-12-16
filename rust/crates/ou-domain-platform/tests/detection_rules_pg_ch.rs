//! `DetectionRules:EvaluateDetectionRules` on the test PostgreSQL and ClickHouse: security
//! events stored as ingest stores them, rules saved as the Dashboard saves them, and the effects
//! of a run read back - the alerts and incidents opened through their hooks, the Detection
//! Findings written into the events, the cases and detections the ingest opened and joined, and
//! what each rule's row says of its run. Node's `DetectionRuleEvaluator` is the reference.

// A security event row has more columns than `json!` expands by default.
#![recursion_limit = "256"]

use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient, ClickHouseConfig,
    QuerySettings, Statement,
};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_testkit::TestClickHouseDatabase;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "detection-rules-test-encryption-secret-0123456789";

/// The security events table alone, as the baseline makes it (`SecurityEventItemV1`), on a
/// database of the test's own: the run reads and writes no other.
async fn fresh_clickhouse() -> TestResult<Option<(TestClickHouseDatabase, ClickHouseClient)>> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let server = db.server();
    let mut config = ClickHouseConfig::new(&server.base_url);
    config.database = db.database().to_string();
    config.username = server.username.clone();
    config.password = server.password.clone();
    let client = ClickHouseClient::new(config)?;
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
                `attributeKeys` Array(String) DEFAULT mapKeys(attributes),
                `retentionDate` DateTime, `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() PARTITION BY toYYYYMMDD(time) ORDER BY (projectId, time, primaryEntityId)",
        )
        .await?;
    Ok(Some((db, client)))
}

struct Seeded {
    project_id: Uuid,
}

async fn seed_project(pool: &PgPool) -> TestResult<Seeded> {
    let project_id = Uuid::new_v4();
    let p = project_id;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{p}', 'Detections', 'detections-{s}', 1, 'System', now(), now());
           INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "isClosedStatus", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{p}', 'New', 'new-{s}', '#ef4444', 1, true, false, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'Closed', 'closed-{s}', '#16a34a', 4, false, true, 1, 'System', now(), now());
           INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isCriticalPriority", "isHighPriority", "isMediumPriority", "acknowledgeWithinInMinutes", "containWithinInMinutes", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{p}', 'Critical', 'critical-{s}', '#ef4444', 1, true, false, false, 15, 240, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'High', 'high-{s}', '#f97316', 2, false, true, false, 60, 1440, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'Medium', 'medium-{s}', '#eab308', 3, false, false, true, 720, 4320, 1, 'System', now(), now());
           INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{p}', 'Created', '#dc2626', 1, true, false, false, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'Resolved', '#16a34a', 3, false, false, true, 1, 'System', now(), now());
           INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{p}', 'Critical', 'critical-alert-{s}', '#dc2626', 1, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'High', 'high-alert-{s}', '#f97316', 2, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'Low', 'low-alert-{s}', '#3b82f6', 3, 1, 'System', now(), now());
           INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{p}', 'Identified', 'identified-{s}', '#dc2626', 1, true, false, false, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'Resolved', 'resolved-{s}', '#16a34a', 3, false, false, true, 1, 'System', now(), now());
           INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{p}', 'High', 'high-incident-{s}', '#f97316', 1, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'Low', 'low-incident-{s}', '#3b82f6', 2, 1, 'System', now(), now());"#,
        s = p.simple()
    )))
    .execute(pool)
    .await?;
    Ok(Seeded { project_id })
}

fn hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let incidents = ou_domain_incidents::hooks::IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_encryption_secret(SECRET);
    ou_domain_incidents::hooks::register_model_hooks(&mut hooks, &incidents)?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

/// A failed sign-in, stored as ingest stores a security event: it happened at `time` and
/// arrived at `arrived`.
fn sign_in_event(
    project_id: Uuid,
    user: &str,
    ip: &str,
    time: DateTime<Utc>,
    arrived: DateTime<Utc>,
) -> Value {
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(arrived),
        "projectId": project_id.to_string(),
        "primaryEntityId": project_id.to_string(),
        "primaryEntityType": "Unknown",
        "time": format_clickhouse_datetime64(time),
        "eventUid": Uuid::new_v4().to_string(),
        "categoryUid": 3,
        "categoryName": "Identity & Access Management",
        "classUid": 3002,
        "className": "Authentication",
        "activityName": "Logon",
        "severityId": 3,
        "severityName": "Medium",
        "statusName": "Failure",
        "message": format!("Failed password for {user} from {ip} port 52314 ssh2"),
        "vendorName": "OpenSSH",
        "productName": "SSH",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": user, "principalHost": "web-01", "principalIp": ip, "principalProcess": "",
        "processName": "", "processPath": "", "processCommandLine": "",
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 22, "targetResource": "",
        "observables": [user, ip],
        "traceId": "", "spanId": "", "sessionId": "", "requestOutcome": "",
        "attributes": { "oneuptime.log.format": "ssh-sign-in" },
        "retentionDate": format_clickhouse_datetime(arrived + Duration::days(30)),
    })
}

async fn store_events(ch: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes("SecurityEventItemV1", body.as_bytes())
        .await?;
    Ok(())
}

const FAILED_SIGN_IN_SIGMA: &str = r#"
title: Failed sign-in
id: 4a2f0c1e-1111-4111-8111-111111111111
level: high
tags:
  - attack.credential_access
  - attack.t1110
detection:
  selection:
    statusName: Failure
    className: Authentication
  condition: selection
"#;

#[allow(clippy::too_many_arguments)]
async fn save_rule(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    yaml: &str,
    threshold: i32,
    create_alert: Option<bool>,
    create_incident: Option<bool>,
    write_finding: Option<bool>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "evaluationIntervalInMinutes", "groupByField", "matchCountThreshold",
               "shouldCreateAlert", "shouldCreateIncident", "shouldWriteDetectionFinding",
               "shouldCreateCase", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, true, false, 5, 'principalIp', $5,
                     COALESCE($6, true), COALESCE($7, false), COALESCE($8, true), true,
                     'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(yaml)
    .bind(threshold)
    .bind(create_alert)
    .bind(create_incident)
    .bind(write_finding)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn count(pool: &PgPool, sql: &str, project_id: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_one(pool)
        .await?)
}

async fn findings_of(ch: &ClickHouseClient, rule_id: Uuid) -> TestResult<Vec<Value>> {
    let mut stmt =
        Statement::from_sql("SELECT eventUid, message, className, observables, attributes FROM ");
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE ruleId = ");
    stmt.push_param(ou_db_ch::ChParamType::String, rule_id.to_string());
    stmt.push_sql(" ORDER BY message");
    Ok(ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await?)
}

#[tokio::test]
async fn a_run_opens_alerts_incidents_findings_and_cases_as_each_rule_says_and_skips_its_exceptions(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let seeded = seed_project(&pool).await?;
    let project = seeded.project_id;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    let now = Utc::now();
    let arrived = now - Duration::minutes(4);
    let happened = now - Duration::minutes(5);
    let mut rows = Vec::new();
    for _ in 0..3 {
        rows.push(sign_in_event(
            project,
            "alice",
            "203.0.113.7",
            happened,
            arrived,
        ));
    }
    rows.push(sign_in_event(
        project,
        "bob",
        "198.51.100.9",
        happened,
        arrived,
    ));
    // The scanner the team runs on purpose: the rule's exception skips it.
    rows.push(sign_in_event(
        project,
        "svc-scanner",
        "203.0.113.50",
        happened,
        arrived,
    ));
    // An event that arrived after the run's reach (two minutes behind the clock) waits.
    rows.push(sign_in_event(project, "late", "192.0.2.77", now, now));
    store_events(&ch, &rows).await?;

    let each = save_rule(
        &pool,
        project,
        "Failed sign-in",
        FAILED_SIGN_IN_SIGMA,
        1,
        None,
        Some(true),
        None,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "DetectionRuleException" ("_id", "version", "projectId", "detectionRuleId",
               "kind", "entityType", "value", "reason", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Entity', 'User', 'svc-*', 'Our own scanner', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(each)
    .execute(&pool)
    .await?;
    let brute = save_rule(
        &pool,
        project,
        "Brute force",
        FAILED_SIGN_IN_SIGMA,
        3,
        Some(false),
        None,
        Some(false),
    )
    .await?;
    let correlation = save_rule(
        &pool,
        project,
        "Spray then success",
        "title: Spray\ncorrelation:\n  type: event_count\n  rules: [a]\n  group-by: [principalIp]\n  timespan: 10m\n",
        1,
        None,
        None,
        None,
    )
    .await?;

    let summary = evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(120)).await?;
    assert_eq!(summary.rules_checked, 3, "{summary:?}");
    assert_eq!(summary.rules_evaluated, 2, "{summary:?}");
    assert_eq!(summary.rules_failed, 1, "{summary:?}");

    // The rule that fires on each match: one alert and one incident per address, through their
    // hooks (they hold a state and a number), never for the address its exception skips.
    let alerts = sqlx::query(
        r#"SELECT "title", "seriesFingerprint", "currentAlertStateId", "alertNumber", "isCreatedAutomatically", "rootCause"
           FROM "Alert" WHERE "projectId" = $1 ORDER BY "title""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let titles: Vec<String> = alerts.iter().map(|r| r.get("title")).collect();
    assert_eq!(
        titles,
        vec![
            "[Detection] Failed sign-in — 198.51.100.9".to_string(),
            "[Detection] Failed sign-in — 203.0.113.7".to_string(),
        ]
    );
    for alert in &alerts {
        let fingerprint: String = alert.get("seriesFingerprint");
        assert!(
            fingerprint.starts_with(&format!("detection-rule:{each}:")),
            "{fingerprint}"
        );
        assert!(alert
            .get::<Option<Uuid>, _>("currentAlertStateId")
            .is_some());
        assert!(alert.get::<Option<i32>, _>("alertNumber").is_some());
        assert_eq!(
            alert.get::<Option<bool>, _>("isCreatedAutomatically"),
            Some(true)
        );
        assert_eq!(
            alert.get::<Option<String>, _>("rootCause").as_deref(),
            Some("Sigma detection rule \"Failed sign-in\" matched security events.")
        );
    }
    assert_eq!(
        count(
            &pool,
            r#"SELECT COUNT(*) FROM "Incident" WHERE "projectId" = $1"#,
            project
        )
        .await?,
        2
    );

    // Detection Findings: the rule that writes them wrote one per address; the one with the
    // switch off wrote none.
    let findings = findings_of(&ch, each).await?;
    assert_eq!(findings.len(), 2, "{findings:?}");
    for finding in &findings {
        assert_eq!(
            finding.get("className").and_then(Value::as_str),
            Some("Detection Finding")
        );
        let uid = finding
            .get("eventUid")
            .and_then(Value::as_str)
            .unwrap_or("");
        assert!(
            uid.starts_with(&format!("detection:{each}:detection-rule:{each}:")),
            "{uid}"
        );
        assert!(uid.contains(":run:"), "{uid}");
    }
    assert!(findings.iter().any(|f| f
        .get("message")
        .and_then(Value::as_str)
        .is_some_and(|m| m == "Detection: Failed sign-in — 203.0.113.7 (3 events)")));
    assert!(findings_of(&ch, brute).await?.is_empty());

    // Cases: one per address. The counting rule's match on 203.0.113.7 joined that address's
    // case, so it holds two detections; it opened no alert.
    let cases = sqlx::query(
        r#"SELECT c."_id", c."groupingKey", c."detectionCount", c."source", c."caseNumber", p."name" AS "priority"
           FROM "SecurityCase" c JOIN "SecurityCasePriority" p ON p."_id" = c."securityCasePriorityId"
           WHERE c."projectId" = $1 ORDER BY c."groupingKey""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let keys: Vec<String> = cases.iter().map(|r| r.get("groupingKey")).collect();
    assert_eq!(
        keys,
        vec![
            "entity:198.51.100.9".to_string(),
            "entity:203.0.113.7".to_string()
        ]
    );
    for case in &cases {
        assert_eq!(
            case.get::<Option<String>, _>("source").as_deref(),
            Some("Detection Rule")
        );
        assert!(case.get::<Option<i32>, _>("caseNumber").is_some());
        // A high Sigma level opens the case at the project's high priority.
        assert_eq!(case.get::<String, _>("priority"), "High");
    }
    let joined: i32 = cases[1]
        .get::<Option<i32>, _>("detectionCount")
        .unwrap_or(0);
    assert_eq!(joined, 2);
    let detections = sqlx::query(
        r#"SELECT "detectionRuleId", "eventCount", "fireCount", "recentFiringKeys", "matchedEvents", "eventUid"
           FROM "SecurityDetection" WHERE "projectId" = $1 AND "securityCaseId" = $2"#,
    )
    .bind(project)
    .bind(cases[1].get::<Uuid, _>("_id"))
    .fetch_all(&pool)
    .await?;
    assert_eq!(detections.len(), 2);
    for detection in &detections {
        assert_eq!(detection.get::<Option<i32>, _>("eventCount"), Some(3));
        let kept: Option<Value> = detection.get("matchedEvents");
        let events = kept
            .as_ref()
            .and_then(|k| k.get("events"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        assert_eq!(events, 3, "the detection keeps the events it matched");
        let keys: Option<Value> = detection.get("recentFiringKeys");
        assert!(keys
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|k| !k.is_empty()));
    }
    let feed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "securityCaseFeedEventType" FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 ORDER BY "createdAt""#,
    )
    .bind(cases[1].get::<Uuid, _>("_id"))
    .fetch_all(&pool)
    .await?;
    assert!(feed.contains(&"CaseOpened".to_string()), "{feed:?}");
    assert!(feed.contains(&"DetectionAdded".to_string()), "{feed:?}");
    assert!(!feed.contains(&"CaseCreated".to_string()), "{feed:?}");
    // Nothing anywhere names the address the exception skips, nor the event that arrived late.
    for skipped in ["203.0.113.50", "192.0.2.77"] {
        assert_eq!(
            count(
                &pool,
                &format!(r#"SELECT COUNT(*) FROM "SecurityCase" WHERE "projectId" = $1 AND "groupingKey" LIKE '%{skipped}%'"#),
                project
            )
            .await?,
            0
        );
    }

    // What each rule's row says of its run.
    let rule_row = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"SELECT "lastEvaluatedAt", "evaluatingUntil", "lastFailedAt", "lastError", "lastMatchAt"
                   FROM "DetectionRule" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    let ran = rule_row(each).await?;
    let judged_until: Option<DateTime<Utc>> = ran.get("lastEvaluatedAt");
    let expected_until = now - Duration::seconds(120);
    assert!(judged_until.is_some_and(|at| (at - expected_until).num_seconds().abs() <= 1));
    assert!(ran
        .get::<Option<DateTime<Utc>>, _>("evaluatingUntil")
        .is_none());
    assert!(ran.get::<Option<String>, _>("lastError").is_none());
    assert!(ran.get::<Option<DateTime<Utc>>, _>("lastMatchAt").is_some());
    let failed = rule_row(correlation).await?;
    assert!(failed
        .get::<Option<DateTime<Utc>>, _>("lastEvaluatedAt")
        .is_none());
    assert!(failed
        .get::<Option<DateTime<Utc>>, _>("lastFailedAt")
        .is_some());
    assert_eq!(
        failed.get::<Option<String>, _>("lastError").as_deref(),
        Some("Correlation rules are not evaluated by this OneUptime server yet.")
    );

    // The run after: what arrived late is judged now, once, by when it arrived; the alerts of
    // what fired before are not opened again.
    let later = now + Duration::minutes(6);
    let summary = evaluate_due_detection_rules(&deps, later, StdDuration::from_secs(120)).await?;
    assert!(summary.rules_evaluated >= 1, "{summary:?}");
    let alert_titles: Vec<String> = sqlx::query_scalar(
        r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1 ORDER BY "title""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(alert_titles.len(), 3, "{alert_titles:?}");
    assert!(alert_titles.contains(&"[Detection] Failed sign-in — 192.0.2.77".to_string()));
    Ok(())
}

#[tokio::test]
async fn a_stretch_judged_again_after_a_stop_does_each_firing_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let seeded = seed_project(&pool).await?;
    let project = seeded.project_id;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let now = Utc::now();
    let rows = vec![sign_in_event(
        project,
        "alice",
        "203.0.113.7",
        now - Duration::minutes(5),
        now - Duration::minutes(4),
    )];
    store_events(&ch, &rows).await?;
    let rule = save_rule(
        &pool,
        project,
        "Failed sign-in",
        FAILED_SIGN_IN_SIGMA,
        1,
        None,
        None,
        None,
    )
    .await?;

    evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(120)).await?;
    let first: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "lastEvaluatedAt" FROM "DetectionRule" WHERE "_id" = $1"#)
            .bind(rule)
            .fetch_one(&pool)
            .await?;
    let judged_until = first.ok_or("the rule recorded no run")?;
    let stretch_start = judged_until - Duration::minutes(5);

    // A worker that stopped after the firing's effects but before recording where it got to
    // leaves the stretch marked on the rule; the next run judges it again, exactly.
    sqlx::query(
        r#"UPDATE "DetectionRule" SET "lastEvaluatedAt" = $2, "evaluatingUntil" = $3 WHERE "_id" = $1"#,
    )
    .bind(rule)
    .bind(stretch_start)
    .bind(judged_until)
    .execute(&pool)
    .await?;
    let summary = evaluate_due_detection_rules(
        &deps,
        judged_until + Duration::minutes(8),
        StdDuration::from_secs(120),
    )
    .await?;
    assert_eq!(summary.rules_evaluated, 1, "{summary:?}");
    assert_eq!(summary.findings_written, 0, "{summary:?}");
    assert_eq!(summary.alerts_created, 0, "{summary:?}");
    assert_eq!(findings_of(&ch, rule).await?.len(), 1);
    let detection = sqlx::query(
        r#"SELECT "fireCount", "eventCount" FROM "SecurityDetection" WHERE "detectionRuleId" = $1"#,
    )
    .bind(rule)
    .fetch_one(&pool)
    .await?;
    assert_eq!(detection.get::<Option<i32>, _>("fireCount"), Some(1));
    assert_eq!(detection.get::<Option<i32>, _>("eventCount"), Some(1));
    assert_eq!(
        count(
            &pool,
            r#"SELECT COUNT(*) FROM "Alert" WHERE "projectId" = $1"#,
            project
        )
        .await?,
        1
    );
    Ok(())
}
