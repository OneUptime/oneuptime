//! `DetectionRules:EvaluateDetectionRules` on the test PostgreSQL and ClickHouse: security
//! events stored as ingest stores them, rules saved as the Dashboard saves them, and the effects
//! of a run read back - the alerts and incidents opened through their hooks, the Detection
//! Findings written into the events, the cases and detections the ingest opened and joined, and
//! what each rule's row says of its run. Node's `DetectionRuleEvaluator` is the reference.

// A security event row has more columns than `json!` expands by default.
use crate::common::stored_jobs::StoredJobs;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient, ClickHouseConfig,
    QuerySettings, Statement,
};
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::detection_rule_evaluator::real_time::evaluate_real_time;
use ou_domain_platform::detection_rule_exceptions::{
    exception_match, DetectionRuleException, KIND_VALUE,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::sigma_clickhouse::compile as compile_sigma;
use ou_domain_platform::testing::follow_ups::run_follow_ups;
use ou_jobs::PgJobQueue;
use ou_security::sigma::parse_rule as parse_sigma_rule;
use ou_security::sigma::screen::{screen_row, ScreenVerdict};
use ou_security_rules::real_time::{self, RealTimeJob, REAL_TIME_JOB};
use ou_testkit::TestClickHouseDatabase;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "detection-rules-test-encryption-secret-0123456789";

/// The tables a run reads and writes, as the baseline makes them, on a database of the test's own.
pub(crate) async fn fresh_clickhouse(
) -> TestResult<Option<(TestClickHouseDatabase, ClickHouseClient)>> {
    Ok(fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?)
}

pub(crate) struct Seeded {
    pub(crate) project_id: Uuid,
}

pub(crate) async fn seed_project(pool: &PgPool) -> TestResult<Seeded> {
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

pub(crate) fn hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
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
pub(crate) fn sign_in_event(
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

pub(crate) async fn store_events(ch: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes("SecurityEventItemV1", body.as_bytes())
        .await?;
    Ok(())
}

pub(crate) const FAILED_SIGN_IN_SIGMA: &str = r#"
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
pub(crate) async fn save_rule(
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
    let told = ToldWorkflows::install(&pool);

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
    let titles: Vec<String> = alerts
        .iter()
        .map(|r| r.try_get("title"))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        titles,
        vec![
            "[Detection] Failed sign-in — 198.51.100.9".to_string(),
            "[Detection] Failed sign-in — 203.0.113.7".to_string(),
        ]
    );
    for alert in &alerts {
        let fingerprint: String = alert.try_get("seriesFingerprint")?;
        assert!(
            fingerprint.starts_with(&format!("detection-rule:{each}:")),
            "{fingerprint}"
        );
        assert!(alert
            .try_get::<Option<Uuid>, _>("currentAlertStateId")?
            .is_some());
        assert!(alert.try_get::<Option<i32>, _>("alertNumber")?.is_some());
        assert_eq!(
            alert.try_get::<Option<bool>, _>("isCreatedAutomatically")?,
            Some(true)
        );
        assert_eq!(
            alert.try_get::<Option<String>, _>("rootCause")?.as_deref(),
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
    let keys: Vec<String> = cases
        .iter()
        .map(|r| r.try_get("groupingKey"))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        keys,
        vec![
            "entity:198.51.100.9".to_string(),
            "entity:203.0.113.7".to_string()
        ]
    );
    for case in &cases {
        assert_eq!(
            case.try_get::<Option<String>, _>("source")?.as_deref(),
            Some("Detection Rule")
        );
        assert!(case.try_get::<Option<i32>, _>("caseNumber")?.is_some());
        // A high Sigma level opens the case at the project's high priority.
        assert_eq!(case.try_get::<String, _>("priority")?, "High");
    }
    let joined: i32 = cases[1]
        .try_get::<Option<i32>, _>("detectionCount")?
        .unwrap_or(0);
    assert_eq!(joined, 2);
    let second_case_id: Uuid = cases[1].try_get("_id")?;
    let detections = sqlx::query(
        r#"SELECT "detectionRuleId", "eventCount", "fireCount", "recentFiringKeys", "matchedEvents", "eventUid"
           FROM "SecurityDetection" WHERE "projectId" = $1 AND "securityCaseId" = $2"#,
    )
    .bind(project)
    .bind(second_case_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(detections.len(), 2);
    for detection in &detections {
        assert_eq!(detection.try_get::<Option<i32>, _>("eventCount")?, Some(3));
        let kept: Option<Value> = detection.try_get("matchedEvents")?;
        let events = kept
            .as_ref()
            .and_then(|k| k.get("events"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        assert_eq!(events, 3, "the detection keeps the events it matched");
        let keys: Option<Value> = detection.try_get("recentFiringKeys")?;
        assert!(keys
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|k| !k.is_empty()));
    }
    let feed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "securityCaseFeedEventType" FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 ORDER BY "createdAt""#,
    )
    .bind(second_case_id)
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
    let judged_until: Option<DateTime<Utc>> = ran.try_get("lastEvaluatedAt")?;
    let expected_until = now - Duration::seconds(120);
    assert!(judged_until.is_some_and(|at| (at - expected_until).num_seconds().abs() <= 1));
    assert!(ran
        .try_get::<Option<DateTime<Utc>>, _>("evaluatingUntil")?
        .is_none());
    assert!(ran.try_get::<Option<String>, _>("lastError")?.is_none());
    assert!(ran
        .try_get::<Option<DateTime<Utc>>, _>("lastMatchAt")?
        .is_some());
    let failed = rule_row(correlation).await?;
    assert!(failed
        .try_get::<Option<DateTime<Utc>>, _>("lastEvaluatedAt")?
        .is_none());
    assert!(failed
        .try_get::<Option<DateTime<Utc>>, _>("lastFailedAt")?
        .is_some());
    assert_eq!(
        failed.try_get::<Option<String>, _>("lastError")?.as_deref(),
        Some("Sigma correlation \"Spray\": an event_count correlation needs a condition, such as `gte: 10`.")
    );
    // The workflows that wait for a rule heard that it matched, and why one failed.
    let heard = |rule: Uuid, column: &str| -> usize {
        (told.updated("DetectionRule").iter())
            .filter(|(id, columns)| {
                *id == rule.to_string() && columns.get(column).is_some_and(|now| !now.is_null())
            })
            .count()
    };
    assert_eq!(
        (heard(each, "lastMatchAt"), heard(each, "lastError")),
        (1, 0)
    );
    assert_eq!(
        (
            heard(correlation, "lastMatchAt"),
            heard(correlation, "lastError")
        ),
        (0, 1)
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

/// While the server opens no alerts, or no incidents, by itself, a rule's findings and its case are
/// as ever, and its next run that still matches opens what was held back (#20674).
#[tokio::test]
async fn a_rule_that_still_matches_opens_its_records_once_the_server_opens_them_again() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let usual = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let rule = save_rule(
        &pool,
        project,
        "Failed sign-in",
        FAILED_SIGN_IN_SIGMA,
        1,
        Some(true),
        Some(true),
        None,
    )
    .await?;
    let how_many = |table: &str| {
        let sql = format!(r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1"#);
        let pool = pool.clone();
        async move { count(&pool, &sql, project).await }
    };

    let mut now = Utc::now();
    let mut findings = 0;
    let no_alerts = ("DISABLE_AUTOMATIC_ALERT_CREATION", "true");
    let no_incidents = ("DISABLE_AUTOMATIC_INCIDENT_CREATION", "true");
    for (settings, alerts, incidents) in [
        (vec![no_alerts, no_incidents], 0, 0),
        (vec![no_incidents], 1, 0),
        (vec![no_alerts], 1, 1),
    ] {
        let at = now - Duration::minutes(4);
        let event = sign_in_event(project, "alice", "203.0.113.7", at, at);
        store_events(&ch, &[event]).await?;
        let deps = usual.clone().with_env(EnvSource::from_pairs(settings));
        let summary = evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(120)).await?;
        assert_eq!(summary.rules_evaluated, 1, "{summary:?}");
        assert_eq!(how_many("Alert").await?, alerts);
        assert_eq!(how_many("Incident").await?, incidents);
        assert_eq!(how_many("SecurityCase").await?, 1);
        findings += 1;
        assert_eq!(findings_of(&ch, rule).await?.len(), findings);
        assert_eq!(runs_of(&pool, rule).await?.last_error, None);
        now += Duration::minutes(6);
    }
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
    assert_eq!(detection.try_get::<Option<i32>, _>("fireCount")?, Some(1));
    assert_eq!(detection.try_get::<Option<i32>, _>("eventCount")?, Some(1));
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

/// A sign-in that worked, as [`sign_in_event`] stores one that failed.
fn sign_in_that_worked(
    project: Uuid,
    user: &str,
    ip: &str,
    time: DateTime<Utc>,
    arrived: DateTime<Utc>,
) -> Value {
    let mut event = sign_in_event(project, user, ip, time, arrived);
    event["statusName"] = json!("Success");
    event["message"] = json!(format!("Accepted password for {user} from {ip}"));
    event
}

const MANY_FAILURES: &str = "title: Many failures
name: many_failures
correlation:
  type: event_count
  rules: [failed_sign_in]
  group-by: principalUser
  timespan: 5m
  condition: {gte: 5}
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection: {className: Authentication, statusName: Failure}
  condition: selection";

pub(crate) async fn findings_by_message(
    ch: &ClickHouseClient,
    rule: Uuid,
) -> TestResult<Vec<String>> {
    Ok(findings_of(ch, rule)
        .await?
        .iter()
        .map(|finding| finding["message"].as_str().unwrap_or("").to_string())
        .collect())
}

#[tokio::test]
async fn correlations_fire_once_for_each_group_their_events_complete() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let now = Utc::now();
    let arrived = now - Duration::minutes(4);
    let at = |seconds: i64| now - Duration::minutes(6) + Duration::seconds(seconds);
    let yesterday = now - Duration::days(1);

    let (office, attacker, home) = ("192.0.2.10", "203.0.113.7", "192.0.2.99");
    let mut rows = vec![
        // What came before: where each person signs in from.
        sign_in_that_worked(project, "alice", office, yesterday, yesterday),
        sign_in_that_worked(project, "erin", home, yesterday, yesterday),
        // Alice's password is guessed, then used; Erin signs in from home as ever; Frank, whom
        // nothing was seen of before, from anywhere is nothing new.
        sign_in_that_worked(project, "alice", attacker, at(60), arrived),
        sign_in_that_worked(project, "erin", home, at(61), arrived),
        sign_in_that_worked(project, "frank", "198.51.100.1", at(62), arrived),
    ];
    for attempt in 0..5 {
        rows.push(sign_in_event(
            project,
            "alice",
            attacker,
            at(attempt * 5),
            arrived,
        ));
    }
    // Two more people from the same address: three in all, and one failure each.
    for user in ["bob", "carol"] {
        rows.push(sign_in_event(project, user, attacker, at(30), arrived));
    }
    store_events(&ch, &rows).await?;

    let save = |name: &'static str, yaml: String| {
        let pool = pool.clone();
        async move { save_rule(&pool, project, name, &yaml, 1, None, None, None).await }
    };
    let worked = save(
        "Signed in",
        "title: Signed in\nname: signed_in\ndetection:\n  s: {statusName: Success}\n  condition: s"
            .to_string(),
    )
    .await?;
    sqlx::query(r#"UPDATE "DetectionRule" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(worked)
        .execute(&pool)
        .await?;
    // The second step is the project's other rule, read by its name.
    let guessed = save(
        "Guessed password",
        format!("title: Guessed\nlevel: critical\ncorrelation:\n  type: temporal_ordered\n  rules: [many_failures, signed_in]\n  group-by: principalUser\n  timespan: 10m\n---\n{MANY_FAILURES}"),
    )
    .await?;
    let together = save(
        "Failures and a sign-in",
        format!("title: Both\ncorrelation:\n  type: temporal\n  rules: [many_failures, signed_in]\n  group-by: principalUser\n  timespan: 10m\n---\n{MANY_FAILURES}"),
    )
    .await?;
    let failed_sign_in = MANY_FAILURES.split("---\n").nth(1).unwrap_or("");
    let spray = save(
        "Password spray",
        format!("title: Spray\ncorrelation:\n  type: value_count\n  rules: [failed_sign_in]\n  group-by: principalIp\n  timespan: 10m\n  condition: {{gte: 3, field: principalUser}}\n---\n{failed_sign_in}"),
    )
    .await?;
    let new_address = save(
        "New address",
        "title: New address\ncorrelation:\n  type: new_value\n  rules: [signed_in]\n  group-by: who\n  timespan: 7d\n  condition: {field: principalIp}\n  aliases: {who: {signed_in: principalUser}}"
            .to_string(),
    )
    .await?;

    let summary = evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(240)).await?;
    assert_eq!(
        (summary.rules_evaluated, summary.rules_failed),
        (4, 0),
        "{summary:?}"
    );
    assert_eq!(
        findings_by_message(&ch, guessed).await?,
        ["Detection: Guessed password — alice (6 events; Many failures (5+ events in 5 minutes), then Signed in, 40 seconds apart)"]
    );
    assert_eq!(
        findings_by_message(&ch, together).await?,
        ["Detection: Failures and a sign-in — alice (6 events; Many failures (5+ events in 5 minutes), Signed in, within 40 seconds)"]
    );
    assert_eq!(
        findings_by_message(&ch, spray).await?,
        [format!("Detection: Password spray — {attacker} (7 events; 3 different principalUser values in 10 minutes (7 events))")]
    );
    let findings = findings_of(&ch, new_address).await?;
    assert_eq!(findings.len(), 1, "{findings:?}");
    let summary_text = format!("First principalIp in 1 week: {attacker}");
    assert_eq!(
        findings[0]["message"],
        format!("Detection: New address — alice (1 events; {summary_text})")
    );
    assert_eq!(findings[0]["observables"], json!(["alice", attacker]));
    let attributes = &findings[0]["attributes"];
    assert_eq!(
        attributes["oneuptime.detection.correlation_type"],
        "new_value"
    );
    assert_eq!(attributes["oneuptime.detection.summary"], summary_text);
    assert_eq!(attributes["oneuptime.detection.group_value"], "alice");

    // The alert and the case say what happened, and the case keeps the events behind it.
    let described: String = sqlx::query_scalar(
        r#"SELECT "description" FROM "Alert" WHERE "projectId" = $1 AND "title" = '[Detection] Guessed password — alice'"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert!(
        described.contains("What happened: Many failures (5+ events in 5 minutes), then Signed in, 40 seconds apart."),
        "{described}"
    );
    let kept: Value = sqlx::query_scalar(
        r#"SELECT "matchedEvents" FROM "SecurityDetection" WHERE "detectionRuleId" = $1"#,
    )
    .bind(guessed)
    .fetch_one(&pool)
    .await?;
    assert!(
        kept.to_string().contains("Accepted password for alice"),
        "{kept}"
    );

    // One more failure arrives late: the groups it is in were complete before it, and fire no
    // more. One more person tried from another address completes a group of its own.
    let late = now + Duration::minutes(4);
    let mut more = vec![sign_in_event(project, "alice", attacker, at(20), late)];
    for user in ["bob", "carol", "dave"] {
        more.push(sign_in_event(project, user, "198.51.100.77", at(90), late));
    }
    store_events(&ch, &more).await?;
    let later = now + Duration::minutes(8);
    let summary = evaluate_due_detection_rules(&deps, later, StdDuration::from_secs(240)).await?;
    assert_eq!(
        (summary.rules_evaluated, summary.rules_failed),
        (4, 0),
        "{summary:?}"
    );
    assert_eq!(findings_of(&ch, guessed).await?.len(), 1);
    assert_eq!(findings_of(&ch, together).await?.len(), 1);
    assert_eq!(findings_of(&ch, new_address).await?.len(), 1);
    let spray = findings_by_message(&ch, spray).await?;
    assert_eq!(spray.len(), 2, "{spray:?}");
    assert!(spray
        .iter()
        .any(|message| message.contains("198.51.100.77 (3 events")));
    Ok(())
}

#[tokio::test]
async fn a_rule_that_reads_watchlists_matches_their_values_and_names_one_the_project_lacks(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let now = Utc::now();
    let (happened, arrived) = (now - Duration::minutes(5), now - Duration::minutes(4));
    let rows: Vec<Value> = [
        ("Alice", "203.0.113.7"),
        ("svc-backup", "203.0.113.8"),
        ("bob", "203.0.113.9"),
        ("carol", "198.51.100.20"),
        ("dave", "192.0.2.5"),
    ]
    .into_iter()
    .map(|(user, ip)| sign_in_event(project, user, ip, happened, arrived))
    .collect();
    store_events(&ch, &rows).await?;

    let feed = Uuid::new_v4();
    let watchlist = |name: &'static str,
                     entity_type: &'static str,
                     source: &'static str,
                     values: Vec<&'static str>| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType",
                       "source", "threatIntelFeedId", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, 'System', NOW(), NOW())"#,
            )
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(entity_type)
            .bind(source)
            .bind((source == "Threat Intel Feed").then_some(feed))
            .execute(&pool)
            .await?;
            for value in values {
                sqlx::query(
                    r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId",
                           "value", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
                )
                .bind(Uuid::new_v4())
                .bind(project)
                .bind(id)
                .bind(value)
                .execute(&pool)
                .await?;
            }
            Ok::<(), sqlx::Error>(())
        }
    };
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" ("_id", "version", "projectId", "name", "feedType", "isEnabled",
               "minimumConfidence", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Bad addresses', 'PlainList', true, 50, 'System', NOW(), NOW())"#,
    )
    .bind(feed)
    .bind(project)
    .execute(&pool)
    .await?;
    watchlist("VIP_users", "User", "Manual", vec!["alice", "svc-*"]).await?;
    watchlist("offices", "IP Address", "Manual", vec!["198.51.100.0/24"]).await?;
    watchlist("bad_addresses", "IP Address", "Threat Intel Feed", vec![]).await?;
    let indicator = |value: &str, revoked: bool| {
        json!({
            "projectId": project.to_string(), "feedId": feed.to_string(), "feedName": "Bad addresses",
            "stixId": format!("indicator--{value}"), "indicatorType": "ipv4-addr",
            "indicatorValue": value, "indicatorName": value, "confidence": 90, "revoked": revoked,
            "validFrom": format_clickhouse_datetime64(now - Duration::days(2)),
            "validUntil": format_clickhouse_datetime64(now + Duration::days(2)),
            "version": 1,
            "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
        })
    };
    let indicators = [
        indicator("203.0.113.9", false),
        indicator("192.0.2.5", true),
    ];
    let body: String = indicators.iter().map(|row| format!("{row}\n")).collect();
    ch.insert_json_each_row_bytes("ThreatIntelIndicatorItemV1", body.as_bytes())
        .await?;

    let reads = |field: &str, list: &str| {
        format!("title: W\ndetection:\n  s:\n    {field}|expand: '%{list}%'\n  condition: s")
    };
    let mut rules = Vec::new();
    for (name, yaml) in [
        ("VIPs", reads("user", "vip_users")),
        ("Offices", reads("observables", "Offices")),
        ("Feed", reads("src_ip", "bad_addresses")),
        ("Missing", reads("user", "no_such_list")),
    ] {
        rules.push(save_rule(&pool, project, name, &yaml, 1, Some(false), None, None).await?);
    }
    let summary = evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(240)).await?;
    assert_eq!(
        (summary.rules_evaluated, summary.rules_failed),
        (3, 1),
        "{summary:?}"
    );
    for (rule, groups) in [
        (rules[0], vec!["203.0.113.7", "203.0.113.8"]),
        (rules[1], vec!["198.51.100.20"]),
        (rules[2], vec!["203.0.113.9"]),
    ] {
        let found = findings_of(&ch, rule).await?;
        let mut values: Vec<&str> = found
            .iter()
            .filter_map(|finding| finding["attributes"]["oneuptime.detection.group_value"].as_str())
            .collect();
        values.sort_unstable();
        assert_eq!(values, groups);
    }
    let error: Option<String> =
        sqlx::query_scalar(r#"SELECT "lastError" FROM "DetectionRule" WHERE "_id" = $1"#)
            .bind(rules[3])
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        error.as_deref(),
        Some("There is no watchlist named no_such_list in this project. Create it under Security Events > Detections > Watchlists, or fix its name in the rule.")
    );
    Ok(())
}

/// The real-time jobs waiting, taken off the queue.
async fn take_real_time_jobs(pool: &PgPool) -> TestResult<Vec<RealTimeJob>> {
    let payloads: Vec<Value> = sqlx::query_scalar(
        r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' = 'DetectionRules:EvaluateRealTime'
           RETURNING "payload""#,
    )
    .fetch_all(pool)
    .await?;
    payloads
        .into_iter()
        .map(|mut payload| Ok(serde_json::from_value(payload["data"].take())?))
        .collect()
}

#[tokio::test]
async fn rules_in_real_time_judge_the_events_of_a_write_once_they_can_be_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?.project_id;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let budget = StdDuration::from_secs(120);
    let each = save_rule(
        &pool,
        project,
        "Root",
        "title: R\ndetection:\n  s: {user: root}\n  condition: s",
        1,
        None,
        None,
        None,
    )
    .await?;
    let three = save_rule(
        &pool,
        project,
        "Three",
        FAILED_SIGN_IN_SIGMA,
        3,
        Some(false),
        None,
        None,
    )
    .await?;
    let off = save_rule(
        &pool,
        project,
        "Off",
        FAILED_SIGN_IN_SIGMA,
        1,
        None,
        None,
        None,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "DetectionRule" SET "isRealTime" = true, "isEnabled" = ("_id" <> $2) WHERE "projectId" = $1"#,
    )
    .bind(project)
    .bind(off)
    .execute(&pool)
    .await?;

    // Nothing a rule may match, nothing queued.
    let now = Utc::now();
    let mut quiet = sign_in_event(project, "ana", "192.0.2.1", now, now);
    quiet["statusName"] = json!("Success");
    assert_eq!(real_time::screen(&pool, project, &[quiet]).await?, 0);

    let address = "203.0.113.7";
    let write: Vec<Value> = ["root", "ana", "bob"]
        .iter()
        .map(|user| sign_in_event(project, user, address, now, now))
        .collect();
    assert_eq!(real_time::screen(&pool, project, &write).await?, 1);
    let job = take_real_time_jobs(&pool).await?.remove(0);
    assert_eq!((job.events.len(), job.rules.len()), (3, 2));

    // Not there yet: looked for again, and no rule says anything of it.
    evaluate_real_time(&deps, &job, budget).await?;
    let again = take_real_time_jobs(&pool).await?.remove(0);
    assert_eq!(again.attempt, 2);
    assert!(findings_of(&ch, each).await?.is_empty());

    store_events(&ch, &write).await?;
    let summary = evaluate_real_time(&deps, &again, budget).await?;
    assert_eq!(
        (summary.rules_evaluated, summary.rules_failed),
        (2, 0),
        "{summary:?}"
    );
    assert_eq!(
        findings_by_message(&ch, each).await?,
        [format!("Detection: Root — {address} (1 events)")]
    );
    assert_eq!(
        findings_by_message(&ch, three).await?,
        [format!("Detection: Three — {address} (3 events)")]
    );
    assert!(findings_of(&ch, off).await?.is_empty());
    assert_eq!(
        count(
            &pool,
            r#"SELECT COUNT(*) FROM "Alert" WHERE "projectId" = $1"#,
            project
        )
        .await?,
        1
    );
    let matched: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "lastMatchAt" FROM "DetectionRule" WHERE "_id" = $1"#)
            .bind(three)
            .fetch_one(&pool)
            .await?;
    assert!(matched.is_some());

    // A window that reached its count fires no more for the events that come after.
    let after = [sign_in_event(project, "eve", address, now, now)];
    store_events(&ch, &after).await?;
    real_time::screen(&pool, project, &after).await?;
    for job in take_real_time_jobs(&pool).await? {
        evaluate_real_time(&deps, &job, budget).await?;
    }
    assert_eq!(findings_of(&ch, three).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_rule_is_checked_when_saved_and_handed_over_as_it_moves_to_real_time() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?.project_id;
    let service = hooked_service(&pool)?;
    let rules = ou_db_pg::metadata::find_table("DetectionRule").ok_or("DetectionRule")?;
    let root = ou_db_pg::InteractionProps::root();
    let save = |yaml: &str, more: Value| {
        let mut record = json!({ "projectId": project, "sigmaRuleYaml": yaml });
        if let (Some(record), Some(more)) = (record.as_object_mut(), more.as_object()) {
            record.extend(more.clone());
        }
        let (service, root) = (Arc::clone(&service), root.clone());
        async move {
            let record = record.as_object().cloned().unwrap_or_default();
            service
                .create(rules, record, &root, Vec::new())
                .await
                .map(|created| created.record)
        }
    };
    let plain = "title: Root signs in\ndetection:\n  s: {user: root}\n  condition: s";
    let expression = plain.replace("user: root", "'user|re': root");
    for (yaml, more, refusal) in [
        ("title: T", json!({}), "Sigma rule: a `detection` mapping is required."),
        (plain, json!({ "matchCountThreshold": 0 }), "Match count threshold must be a whole number between 1 and 1000000."),
        (
            "title: C\ncorrelation:\n  type: event_count\n  rules: [other]\n  timespan: 5m\n  condition: {gte: 2}",
            json!({}),
            "Sigma correlation \"C\": \"other\" is not in this YAML, nor the name or id of one of your detection rules.",
        ),
        (
            &plain.replace("user: root", "'user|expand': '%vips%'"),
            json!({}),
            "There is no watchlist named vips in this project.",
        ),
        (
            &expression,
            json!({ "isRealTime": true }),
            "This rule cannot run in real time. It uses a regular expression (|re)",
        ),
    ] {
        let refused = match save(yaml, more).await {
            Ok(_) => return Err(format!("{yaml} was saved").into()),
            Err(error) => error.to_string(),
        };
        assert!(refused.contains(refusal), "{refused}");
    }

    let created = save(plain, json!({ "isRealTime": false, "isEnabled": true })).await?;
    assert_eq!(created["name"], "Root signs in");
    let id: Uuid = serde_json::from_value(created["_id"].clone())?;
    assert!(take_real_time_jobs(&pool).await?.is_empty());
    let last_run = Utc::now() - Duration::minutes(11);
    sqlx::query(r#"UPDATE "DetectionRule" SET "lastEvaluatedAt" = $2 WHERE "_id" = $1"#)
        .bind(id)
        .bind(last_run)
        .execute(&pool)
        .await?;
    let change = |data: Value| {
        let (service, root) = (Arc::clone(&service), root.clone());
        async move {
            service
                .update_one_by_id(
                    rules,
                    id,
                    data.as_object().cloned().unwrap_or_default(),
                    None,
                    &root,
                )
                .await
        }
    };
    change(json!({ "isRealTime": true })).await?;
    let handover = take_real_time_jobs(&pool).await?.remove(0);
    assert_eq!(handover.rule_id, Some(id));
    let window = handover.window.ok_or("a window")?;
    assert!((window.start_time - last_run).num_seconds().abs() <= 1);
    assert!(window.end_time > Utc::now());

    // Back to its schedule it goes on from now: its events were judged as they came.
    change(json!({ "isRealTime": false })).await?;
    assert!(take_real_time_jobs(&pool).await?.is_empty());
    let resumes: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "lastEvaluatedAt" FROM "DetectionRule" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert!((Utc::now() - resumes).num_seconds() < 180);
    Ok(())
}

/// What a rule's row says of its runs.
#[derive(Debug)]
struct RunsOf {
    last_match_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
}

async fn runs_of(pool: &PgPool, rule: Uuid) -> TestResult<RunsOf> {
    let row =
        sqlx::query(r#"SELECT "lastMatchAt", "lastError" FROM "DetectionRule" WHERE "_id" = $1"#)
            .bind(rule)
            .fetch_one(pool)
            .await?;
    Ok(RunsOf {
        last_match_at: row.try_get("lastMatchAt")?,
        last_error: row.try_get("lastError")?,
    })
}

/// The titles of the project's alerts, sorted here: how a database orders them is its own.
async fn alerts_of(pool: &PgPool, project: Uuid) -> TestResult<Vec<String>> {
    let titles = sqlx::query_scalar(r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1"#);
    let mut titles: Vec<String> = titles.bind(project).fetch_all(pool).await?;
    titles.sort();
    Ok(titles)
}

/// A rule that runs in real time, saved without its hooks.
async fn save_real_time_rule(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    threshold: i32,
) -> TestResult<Uuid> {
    let rule = save_rule(
        pool,
        project,
        name,
        FAILED_SIGN_IN_SIGMA,
        threshold,
        None,
        None,
        None,
    )
    .await?;
    sqlx::query(r#"UPDATE "DetectionRule" SET "isRealTime" = true WHERE "_id" = $1"#)
        .bind(rule)
        .execute(pool)
        .await?;
    Ok(rule)
}

/// What a write queues is what the worker reads: the job as it is stored, run by the executor
/// the worker's runtime has for it (#16970).
#[tokio::test]
async fn a_real_time_rule_opens_its_alert_and_case_from_the_job_its_events_queued() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let worker = StoredJobs::new(&deps).await?;
    let each = save_real_time_rule(&pool, project, "Failed logon", 1).await?;
    let burst = save_real_time_rule(&pool, project, "Failed logon burst", 2).await?;

    let now = Utc::now();
    let address = "198.51.100.9";
    let write: Vec<Value> = ["root", "ana"]
        .iter()
        .map(|user| sign_in_event(project, user, address, now, now))
        .collect();
    store_events(&ch, &write).await?;
    assert_eq!(real_time::screen(&pool, project, &write).await?, 1);
    // The rule that counts is judged by a job of its own, once its window had time to fill.
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(
        ends.len() == 2 && ends.iter().all(Result::is_ok),
        "{ends:?}"
    );

    assert_eq!(
        alerts_of(&pool, project).await?,
        [
            format!("[Detection] Failed logon burst — {address}"),
            format!("[Detection] Failed logon — {address}"),
        ]
    );
    let cases = r#"SELECT COUNT(*) FROM "SecurityCase" WHERE "projectId" = $1"#;
    assert_eq!(count(&pool, cases, project).await?, 1);
    for (rule, name, events) in [(each, "Failed logon", 2), (burst, "Failed logon burst", 2)] {
        assert_eq!(
            findings_by_message(&ch, rule).await?,
            [format!("Detection: {name} — {address} ({events} events)")]
        );
        let runs = runs_of(&pool, rule).await?;
        assert!(runs.last_match_at.is_some(), "{name}: {runs:?}");
        assert_eq!(runs.last_error, None, "{name}");
    }
    Ok(())
}

/// A rule that is created in real time, moved to it or enabled again first reads what arrived
/// before every process screens with it, from the job its hooks queued.
#[tokio::test]
async fn a_rule_that_begins_to_run_in_real_time_reads_what_arrived_before() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let service = hooked_service(&pool)?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let worker = StoredJobs::new(&deps).await?;
    let rules = ou_db_pg::metadata::find_table("DetectionRule").ok_or("DetectionRule")?;
    let root = ou_db_pg::InteractionProps::root();
    let arrived = Utc::now() - Duration::minutes(3);
    let event = |address: &str, at| [sign_in_event(project, "root", address, at, at)];

    store_events(&ch, &event("203.0.113.1", arrived)).await?;
    let record = json!({
        "projectId": project, "name": "Sign-in", "sigmaRuleYaml": FAILED_SIGN_IN_SIGMA,
        "groupByField": "principalIp", "evaluationIntervalInMinutes": 5,
        "isEnabled": true, "isRealTime": true,
    });
    let record = record.as_object().cloned().unwrap_or_default();
    let created = service.create(rules, record, &root, Vec::new()).await?;
    let rule: Uuid = serde_json::from_value(created.record["_id"].clone())?;
    let change = |column: &str, value: bool| {
        let (service, root) = (Arc::clone(&service), root.clone());
        let data = json!({ column: value });
        async move {
            let data = data.as_object().cloned().unwrap_or_default();
            service
                .update_one_by_id(rules, rule, data, None, &root)
                .await
        }
    };
    let mut addresses = vec!["203.0.113.1".to_string()];
    for (step, column) in ["", "isEnabled", "isRealTime"].iter().enumerate() {
        if !column.is_empty() {
            let address = format!("203.0.113.{}", step + 1);
            change(column, false).await?;
            store_events(&ch, &event(&address, Utc::now())).await?;
            change(column, true).await?;
            addresses.push(address);
        }
        let ends = worker.run(REAL_TIME_JOB).await?;
        assert!(ends.len() == 1 && ends[0].is_ok(), "{column}: {ends:?}");
        let found: Vec<String> = addresses
            .iter()
            .map(|address| format!("[Detection] Sign-in — {address}"))
            .collect();
        assert_eq!(alerts_of(&pool, project).await?, found, "{column}");
    }
    Ok(())
}

/// A job that fails before any rule is judged says so on every rule it was for, and is tried
/// again; the try that works takes it back.
#[tokio::test]
async fn a_real_time_job_that_fails_is_the_last_error_of_its_rules() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let away = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let without = StoredJobs::new(&deps.clone().with_clickhouse(away)).await?;
    let worker = StoredJobs::new(&deps.with_clickhouse(ch.clone())).await?;
    let first = save_real_time_rule(&pool, project, "First", 1).await?;
    let second = save_real_time_rule(&pool, project, "Second", 1).await?;
    let other =
        save_real_time_rule(&pool, seed_project(&pool).await?.project_id, "Other", 1).await?;

    let now = Utc::now();
    let write = [sign_in_event(project, "root", "203.0.113.7", now, now)];
    store_events(&ch, &write).await?;
    assert_eq!(real_time::screen(&pool, project, &write).await?, 1);
    for _ in 0..2 {
        let ended = without.run_next(REAL_TIME_JOB).await?;
        let Some(Err(failure)) = &ended else {
            return Err(format!("{ended:?}").into());
        };
        for rule in [first, second] {
            let error = runs_of(&pool, rule).await?.last_error.unwrap_or_default();
            assert!(
                !error.is_empty() && failure.contains(&error),
                "{error}: {failure}"
            );
        }
        assert_eq!(runs_of(&pool, other).await?.last_error, None);
    }
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(ends.len() == 1 && ends[0].is_ok(), "{ends:?}");
    for rule in [first, second] {
        assert_eq!(runs_of(&pool, rule).await?.last_error, None);
        assert_eq!(findings_of(&ch, rule).await?.len(), 1);
    }

    // So does one whose events this release cannot read, by the rules it can.
    PgJobQueue::new(pool.clone())
        .enqueue(&ou_jobs::EnqueueJob {
            max_attempts: 1,
            ..ou_jobs::EnqueueJob::new(
                "Worker",
                json!({
                    "jobName": REAL_TIME_JOB,
                    "data": { "projectId": project, "events": "none", "rules": [{ "ruleId": first }] },
                }),
            )
        })
        .await?;
    assert!(worker.run(REAL_TIME_JOB).await?[0].is_err());
    let error = runs_of(&pool, first).await?.last_error.unwrap_or_default();
    assert!(
        error.starts_with("The events to judge could not be read"),
        "{error}"
    );
    assert_eq!(runs_of(&pool, second).await?.last_error, None);

    // The next write's events are judged all the same.
    let write = [sign_in_event(project, "root", "203.0.113.8", now, now)];
    store_events(&ch, &write).await?;
    real_time::screen(&pool, project, &write).await?;
    assert!(worker.run(REAL_TIME_JOB).await?[0].is_ok());
    assert_eq!(runs_of(&pool, first).await?.last_error, None);
    assert_eq!(findings_of(&ch, first).await?.len(), 2);
    Ok(())
}

/// A handover with more windows than one job has time for goes on in the job after it.
#[tokio::test]
async fn a_handover_longer_than_a_job_goes_on_in_another() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let worker = StoredJobs::new(&deps).await?;
    let rule = save_real_time_rule(&pool, project, "Burst", 2).await?;
    let start_time = Utc::now() - Duration::hours(4);
    let bursts: Vec<Value> = (0..14)
        .flat_map(|n| {
            let at = start_time + Duration::minutes(1 + 10 * i64::from(n));
            let event = move || sign_in_event(project, "root", &format!("203.0.113.{n}"), at, at);
            [event(), event()]
        })
        .collect();
    store_events(&ch, &bursts).await?;
    let window = real_time::TimeRange {
        start_time,
        end_time: Utc::now() - Duration::minutes(2),
    };
    real_time::enqueue_handover(&pool, project, rule, window).await?;

    // The first job's time is up once it judged the windows it reads at once.
    let mut running: Value =
        sqlx::query_scalar(r#"UPDATE "ou_jobs" SET "status" = 'running' RETURNING "payload""#)
            .fetch_one(&pool)
            .await?;
    let job: RealTimeJob = serde_json::from_value(running["data"].take())?;
    evaluate_real_time(&deps, &job, StdDuration::ZERO).await?;
    assert_eq!(findings_of(&ch, rule).await?.len(), 12);
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(ends.len() == 1 && ends[0].is_ok(), "{ends:?}");
    assert_eq!(findings_of(&ch, rule).await?.len(), 14);
    Ok(())
}

/// What the rules missed while every job that judges them failed is judged after the update: from
/// each rule's last run on, and no earlier than the first release that queued such jobs ran.
#[tokio::test]
async fn what_real_time_rules_missed_is_judged_after_the_update() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let worker = StoredJobs::new(&deps).await?;
    let release = ou_db_pg::rust_schema_migrations();
    let update = release
        .iter()
        .position(|migration| migration.name == "JudgeWhatRealTimeDetectionRulesMissed")
        .ok_or("no such migration")?;
    ou_db_pg::run_schema_migrations(&pool, &release[..update]).await?;
    sqlx::query(r#"UPDATE "ou_schema_migrations" SET "appliedAt" = now() - interval '6 hours'"#)
        .execute(&pool)
        .await?;

    let hours_ago = |hours: i64| Utc::now() - Duration::hours(hours);
    let ran = save_real_time_rule(&pool, project, "Ran", 1).await?;
    let never_ran = save_real_time_rule(&pool, project, "Never ran", 1).await?;
    let off = save_real_time_rule(&pool, project, "Off", 1).await?;
    sqlx::query(
        r#"UPDATE "DetectionRule"
           SET "createdAt" = now() - interval '30 days', "isEnabled" = "_id" <> $1,
               "lastEvaluatedAt" = CASE WHEN "_id" = $2 THEN now() - interval '3 hours' END"#,
    )
    .bind(off)
    .bind(ran)
    .execute(&pool)
    .await?;
    let events: Vec<Value> = [7, 4, 2]
        .map(|hours| {
            let (address, at) = (format!("203.0.113.{hours}"), hours_ago(hours));
            sign_in_event(project, "root", &address, at, at)
        })
        .into();
    store_events(&ch, &events).await?;

    // Twice, as the pods of a release start: the rules are read once.
    for _ in 0..2 {
        ou_db_pg::run_schema_migrations(&pool, &release).await?;
    }
    let (jobs, wait): (i64, f64) = sqlx::query_as(
        r#"SELECT COUNT(*), EXTRACT(EPOCH FROM MIN("available_at") - now())::float8 FROM "ou_jobs""#,
    )
    .fetch_one(&pool)
    .await?;
    // Once the servers of the release before have stopped.
    assert!(jobs == 2 && wait > 15.0 * 60.0, "{jobs} jobs in {wait}s");
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(
        ends.len() == 2 && ends.iter().all(Result::is_ok),
        "{ends:?}"
    );
    for (rule, name, hours) in [(ran, "Ran", vec![2]), (never_ran, "Never ran", vec![2, 4])] {
        let mut found = findings_by_message(&ch, rule).await?;
        found.sort();
        let missed: Vec<String> = hours
            .iter()
            .map(|hours| format!("Detection: {name} — 203.0.113.{hours} (1 events)"))
            .collect();
        assert_eq!(found, missed);
    }
    assert!(findings_of(&ch, off).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn detection_rules_link_alerts_and_incidents_to_entities_and_queue_ai_triage_on_new_cases(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let seeded = seed_project(&pool).await?;
    let project = seeded.project_id;

    // Enable AI + automatic security case triage + configure a project LLM provider.
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableAi" = true, "enableAutomaticSecurityCaseTriage" = true
           WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", "version", "projectId", "name", "slug", "llmType", "modelName",
               "isDefault", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Test LLM', $3, 'OpenAI', 'gpt-4o', true, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(format!("test-llm-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;

    // Seed exact-matchable Host, CloudResource, and Service (via log source),
    // plus a private-IP-only Host that must NOT be linked (Possible match only).
    let exact_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" (
               "_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Prod Web 1', $3, 'web-prod-1.acme.internal', '203.0.113.40', 'System', NOW(), NOW())"#,
    )
    .bind(exact_host_id)
    .bind(project)
    .bind(format!("prod-web-1-{}", exact_host_id.simple()))
    .execute(&pool)
    .await?;

    let private_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" (
               "_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Internal Only', $3, 'internal-box.local', '10.20.30.40', 'System', NOW(), NOW())"#,
    )
    .bind(private_host_id)
    .bind(project)
    .bind(format!("internal-only-{}", private_host_id.simple()))
    .execute(&pool)
    .await?;

    let cloud_id = Uuid::new_v4();
    let arn = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc1234";
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudResourceType", "providerResourceId", "inventoriedAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Prod EC2', $3, $4, 'aws', 'AWS::EC2::Instance', $4, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(cloud_id)
    .bind(project)
    .bind(format!("prod-ec2-{}", cloud_id.simple()))
    .bind(arn)
    .execute(&pool)
    .await?;

    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" (
               "_id", "version", "projectId", "name", "slug",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Checkout API', $3, 'System', NOW(), NOW())"#,
    )
    .bind(service_id)
    .bind(project)
    .bind(format!("checkout-{}", service_id.simple()))
    .execute(&pool)
    .await?;

    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    // Scheduled rule creating BOTH alert and incident, plus a case.
    let rule_id = save_rule(
        &pool,
        project,
        "Suspicious host login",
        "title: Suspicious host login\nlevel: high\ndetection:\n  sel:\n    user: intruder\n  condition: sel",
        1,
        Some(true),
        Some(true),
        Some(true),
    )
    .await?;
    sqlx::query(
        r#"UPDATE "DetectionRule"
           SET "groupByField" = 'principalHost'
           WHERE "_id" = $1"#,
    )
    .bind(rule_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let arrived = now - Duration::minutes(4);
    let mut ev = sign_in_event(project, "intruder", "10.20.30.40", arrived, arrived);
    ev["principalHost"] = json!("web-prod-1.acme.internal");
    ev["observables"] = json!(["web-prod-1.acme.internal", "10.20.30.40", arn]);
    ev["attributes"] = json!({
        "oneuptime.log.resource.type": "OpenTelemetry",
        "oneuptime.log.resource.id": service_id.to_string(),
    });
    store_events(&ch, &[ev]).await?;

    let summary = evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(120)).await?;
    assert_eq!(summary.alerts_created, 1);
    assert_eq!(summary.incidents_created, 1);
    assert_eq!(summary.cases_opened, 1);

    // Alert and Incident must be linked to exact_host_id, cloud_id, and service_id — NOT private_host_id!
    let alert_hosts: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "hostId" FROM "AlertHost""#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(alert_hosts, vec![exact_host_id]);
    let alert_clouds: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "cloudResourceId" FROM "AlertCloudResource""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(alert_clouds, vec![cloud_id]);
    let alert_services: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "serviceId" FROM "AlertService""#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(alert_services, vec![service_id]);

    let inc_hosts: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "hostId" FROM "IncidentHost""#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(inc_hosts, vec![exact_host_id]);
    let inc_clouds: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "cloudResourceId" FROM "IncidentCloudResource""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(inc_clouds, vec![cloud_id]);
    let inc_services: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "serviceId" FROM "IncidentService""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(inc_services, vec![service_id]);

    // Newly opened case must have a Queued Investigation AIRun + AIInvestigation job!
    run_follow_ups(&deps, None).await?;
    let case_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCase" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let run_rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        r#"SELECT "_id", "runType", "status" FROM "AIRun"
           WHERE "projectId" = $1 AND "triggeredBySecurityCaseId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(case_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(run_rows.len(), 1);
    assert_eq!(run_rows[0].1, "Investigation");
    assert_eq!(run_rows[0].2, "Queued");
    let queued_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "ou_jobs"
           WHERE "queue" = 'AIInvestigation' AND "payload"->>'runId' = $1"#,
    )
    .bind(run_rows[0].0.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(queued_jobs, 1);

    // Turning automatic triage off prevents queueing AI triage on a new real-time case, while
    // real-time alerts still link to exact entities.
    sqlx::query(
        r#"UPDATE "Project" SET "enableAutomaticSecurityCaseTriage" = false WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;

    let rt_rule = save_rule(
        &pool,
        project,
        "Real-time intruder",
        "title: RT intruder\nlevel: high\ndetection:\n  sel:\n    user: rt_intruder\n  condition: sel",
        1,
        Some(true),
        Some(false),
        Some(true),
    )
    .await?;
    sqlx::query(
        r#"UPDATE "DetectionRule"
           SET "isRealTime" = true, "groupByField" = 'principalHost'
           WHERE "_id" = $1"#,
    )
    .bind(rt_rule)
    .execute(&pool)
    .await?;

    let mut rt_ev = sign_in_event(project, "rt_intruder", "203.0.113.40", now, now);
    rt_ev["principalHost"] = json!("rt-other.acme.internal");
    rt_ev["observables"] = json!(["rt-other.acme.internal", "203.0.113.40"]);
    assert_eq!(
        real_time::screen(&pool, project, &[rt_ev.clone()]).await?,
        1
    );
    store_events(&ch, &[rt_ev]).await?;
    let rt_job = take_real_time_jobs(&pool).await?.remove(0);
    let rt_summary = evaluate_real_time(&deps, &rt_job, StdDuration::from_secs(120)).await?;
    assert_eq!(rt_summary.alerts_created, 1);
    assert_eq!(rt_summary.cases_opened, 1);

    // Public single-holder IP 203.0.113.40 linked exact_host_id onto the real-time alert too!
    let alert_host_links: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "AlertHost" WHERE "hostId" = $1"#)
            .bind(exact_host_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(alert_host_links, 2);

    // Still only 1 AIRun total because automatic triage was turned off before the real-time case.
    let total_runs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "AIRun" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(total_runs, 1);

    Ok(())
}

#[tokio::test]
async fn sigma_clickhouse_windash_all_exists_null_and_windows_paths_execute_and_match_screen(
) -> TestResult {
    let Some((_ch_db, ch)) = fresh_clickhouse().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    let now = Utc::now();

    let mut ev_match = sign_in_event(project, "alice", "203.0.113.10", now, now);
    ev_match["eventUid"] = json!("ev-match");
    ev_match["processCommandLine"] = json!("powershell.exe /enc AAAA -nop");
    ev_match["processPath"] = json!(r"C:\Windows\System32\cmd.exe");
    ev_match["targetPort"] = json!(443);
    ev_match["observables"] = json!(["203.0.113.10"]);

    let mut ev_no_match = sign_in_event(project, "bob", "203.0.113.11", now, now);
    ev_no_match["eventUid"] = json!("ev-no-match");
    ev_no_match["processCommandLine"] = json!("powershell.exe /enc AAAA");
    ev_no_match["processPath"] = json!(r"C:\tools\mycmd.exe");
    ev_no_match["targetPort"] = json!(0);
    ev_no_match["observables"] = json!([]);

    let rows = vec![ev_match.clone(), ev_no_match.clone()];
    store_events(&ch, &rows).await?;

    let cases: &[(&str, &str, Vec<&str>, ScreenVerdict, ScreenVerdict)] = &[
        (
            "windash_all",
            "title: Windash\ndetection:\n  s:\n    cmdline|windash|contains|all:\n      - '-enc'\n      - '-nop'\n  condition: s",
            vec!["ev-match"],
            ScreenVerdict::Yes,
            ScreenVerdict::No,
        ),
        (
            "port_exists",
            "title: Port\ndetection:\n  s:\n    targetPort|exists: true\n  condition: s",
            vec!["ev-match"],
            ScreenVerdict::Yes,
            ScreenVerdict::No,
        ),
        (
            "observables_exists",
            "title: ObsExists\ndetection:\n  s:\n    observables|exists: true\n  condition: s",
            vec!["ev-match"],
            ScreenVerdict::Yes,
            ScreenVerdict::No,
        ),
        (
            "observables_null",
            "title: ObsNull\ndetection:\n  s:\n    observables: null\n  condition: s",
            vec!["ev-no-match"],
            ScreenVerdict::No,
            ScreenVerdict::Yes,
        ),
        (
            "windows_path_endswith",
            "title: WinPath\ndetection:\n  s:\n    Image|endswith: '\\cmd.exe'\n  condition: s",
            vec!["ev-match"],
            ScreenVerdict::Yes,
            ScreenVerdict::No,
        ),
    ];

    for (label, yaml, expected_uids, verdict_match, verdict_no_match) in cases {
        let rule = parse_sigma_rule(yaml)?;
        assert_eq!(
            screen_row(&rule, &ev_match),
            *verdict_match,
            "screen mismatch on ev_match for {label}"
        );
        assert_eq!(
            screen_row(&rule, &ev_no_match),
            *verdict_no_match,
            "screen mismatch on ev_no_match for {label}"
        );

        let cond = compile_sigma(&rule)?;
        let mut stmt = Statement::from_sql(format!(
            "SELECT eventUid FROM {}.SecurityEventItemV1 WHERE projectId = '{}' AND (",
            ch.database(),
            project
        ));
        stmt.append(&cond);
        stmt.push_sql(") ORDER BY eventUid ASC");
        let hits = ch
            .query_statement_json_values(&stmt, &QuerySettings::background())
            .await?;
        let uids: Vec<&str> = hits
            .iter()
            .filter_map(|row| row.get("eventUid").and_then(Value::as_str))
            .collect();
        assert_eq!(
            uids, *expected_uids,
            "ClickHouse SQL mismatch for {label}: {}",
            cond.sql
        );
    }

    Ok(())
}

/// An event may have a class that only its sender knows, and ClickHouse has an index on the classes,
/// those of every project. How much is read for a pattern does not tell whether one of them has it.
#[tokio::test]
async fn a_pattern_on_the_class_of_an_event_says_nothing_of_the_classes_of_others() -> TestResult {
    let Some((_ch_db, ch)) = fresh_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let project = Uuid::new_v4();
    let events = [(project, "Badge Read"), (Uuid::new_v4(), "Door Opened")];
    let events = events.map(|(project, class)| {
        let mut event = sign_in_event(project, "ana", "45.62.9.9", now, now);
        event["className"] = json!(class);
        event
    });
    store_events(&ch, &events).await?;

    // The rules and the exception on the classes that begin so.
    let conditions = |beginning: &str| {
        let rule = |line: &str| {
            let detection = format!("  s:\n    className|{line}\n  condition: s");
            parse_sigma_rule(&format!("title: T\ndetection:\n{detection}"))
                .and_then(|rule| compile_sigma(&rule))
        };
        let exception = exception_match(&DetectionRuleException {
            kind: KIND_VALUE.to_string(),
            field_name: Some("className".to_string()),
            value: Some(format!("{beginning}*")),
            ..DetectionRuleException::default()
        });
        Ok::<_, String>([
            rule(&format!("startswith: {beginning}"))?,
            rule(&format!("re: '^{beginning}'"))?,
            exception.ok_or("an exception of nothing")?,
        ])
    };
    let of_project = |select: &str, condition: &Statement| {
        let mut stmt = Statement::from_sql(format!(
            "{select} FROM {}.SecurityEventItemV1 WHERE projectId = '{project}' AND (",
            ch.database()
        ));
        stmt.append(condition);
        stmt.push_sql(")");
        stmt
    };
    let settings = QuerySettings::background();
    let (own, right, wrong) = (
        conditions("Badge")?,
        conditions("Door")?,
        conditions("Gate")?,
    );
    for (own, (right, wrong)) in own.iter().zip(right.iter().zip(&wrong)) {
        let found = of_project("SELECT eventUid", own);
        let found = ch.query_statement_json_values(&found, &settings).await?;
        assert_eq!(found.len(), 1, "{}", own.sql);
        let mut to_read = Vec::new();
        for guess in [right, wrong] {
            let asked = of_project("EXPLAIN ESTIMATE SELECT eventUid", guess);
            to_read.push(ch.query_statement_json_values(&asked, &settings).await?);
        }
        assert_eq!(to_read[0][0]["rows"], events.len(), "{}", right.sql);
        assert_eq!(to_read[0], to_read[1], "{}", right.sql);
    }
    Ok(())
}

/// Real ClickHouse execution for:
/// - `not` and `1 of` over numeric comparisons when the field is missing (#21779)
/// - IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) under `cidr`, exact match, and watchlists (#21781)
/// - escaped `*` / `?` literals in plain Sigma values (#21796)
#[tokio::test]
async fn sigma_clickhouse_missing_numeric_not_one_of_mapped_ipv4_and_escaped_wildcards(
) -> TestResult {
    let Some((_ch_db, ch)) = fresh_clickhouse().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    let now = Utc::now();

    let mut ev_missing_logon = sign_in_event(project, "adm*in", "45.62.9.9", now, now);
    ev_missing_logon["eventUid"] = json!("sg-1-missing");
    ev_missing_logon["message"] = json!("mimikatz dump");
    ev_missing_logon["attributes"] = json!({});

    let mut ev_low_logon = sign_in_event(project, "admxin", "::ffff:45.62.9.9", now, now);
    ev_low_logon["eventUid"] = json!("sg-2-low");
    ev_low_logon["message"] = json!("normal logon");
    ev_low_logon["attributes"] = json!({ "LogonType": "2" });

    let mut ev_high_logon = sign_in_event(project, "carol", "198.51.100.7", now, now);
    ev_high_logon["eventUid"] = json!("sg-3-high");
    ev_high_logon["message"] = json!("interactive logon");
    ev_high_logon["attributes"] = json!({ "LogonType": "5" });

    store_events(
        &ch,
        &[
            ev_missing_logon.clone(),
            ev_low_logon.clone(),
            ev_high_logon.clone(),
        ],
    )
    .await?;

    let run_rule = |yaml: &str| {
        let ch = ch.clone();
        let yaml = yaml.to_string();
        async move {
            let rule = parse_sigma_rule(&yaml)?;
            let cond = compile_sigma(&rule)?;
            let mut stmt = Statement::from_sql(format!(
                "SELECT eventUid FROM {}.SecurityEventItemV1 WHERE projectId = '{}' AND (",
                ch.database(),
                project
            ));
            stmt.append(&cond);
            stmt.push_sql(") ORDER BY eventUid ASC");
            let hits = ch
                .query_statement_json_values(&stmt, &QuerySettings::background())
                .await?;
            Ok::<Vec<String>, Box<dyn std::error::Error + Send + Sync>>(
                hits.iter()
                    .filter_map(|row| {
                        row.get("eventUid")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .collect(),
            )
        }
    };

    // #21779: `not` with numeric `< 3` MUST include events that lack `LogonType`.
    assert_eq!(
        run_rule(
            "title: NotLowLogon\ndetection:\n  s:\n    eventUid|startswith: sg-\n  f:\n    LogonType|lt: 3\n  condition: s and not f"
        )
        .await?,
        vec!["sg-1-missing", "sg-3-high"]
    );
    // #21779: `1 of s_*` with numeric `>= 3` MUST include events matching `s_a` that lack `LogonType`.
    assert_eq!(
        run_rule(
            "title: OneOfNumeric\ndetection:\n  s_a:\n    message|contains: mimikatz\n  s_b:\n    LogonType|gte: 3\n  condition: 1 of s_*"
        )
        .await?,
        vec!["sg-1-missing", "sg-3-high"]
    );
    // #21781: `::ffff:45.62.9.9` matches both `cidr: 45.62.9.0/24` and exact `45.62.9.9`.
    assert_eq!(
        run_rule(
            "title: MappedCidr\ndetection:\n  s:\n    principalIp|cidr: 45.62.9.0/24\n  condition: s"
        )
        .await?,
        vec!["sg-1-missing", "sg-2-low"]
    );
    assert_eq!(
        run_rule(
            "title: MappedExact\ndetection:\n  s:\n    principalIp: 45.62.9.9\n  condition: s"
        )
        .await?,
        vec!["sg-1-missing", "sg-2-low"]
    );
    // #21796: escaped `\*` matches literal `*` and does not act as a wildcard.
    assert_eq!(
        run_rule(
            "title: EscapedStar\ndetection:\n  s:\n    principalUser: 'adm\\*in'\n  condition: s"
        )
        .await?,
        vec!["sg-1-missing"]
    );
    Ok(())
}
