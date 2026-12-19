//! `ThreatIntel:MatchThreatIntelIndicators` on the test PostgreSQL and ClickHouse, as Node's
//! `ThreatIntelMatcher` checks a feed: the window's events joined against the feed's active
//! indicators - an exact value, an address inside a range (an IPv4-mapped one included), a
//! withdrawn or expired indicator and a Detection Finding never - and each match recorded as the
//! feed asks: an alert, an incident, a Detection Finding, a case through the case ingest with the
//! events behind it, and risk for the addresses it names. A window is checked once.

// An event row is one `json!` of every column.
#![recursion_limit = "256"]

use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    QuerySettings, Statement,
};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::threat_intel::indicator_rows::{
    indicator_row, insert_indicator_rows, IndicatorRow,
};
use ou_domain_platform::threat_intel::matcher::ThreatIntelMatches;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "threat-intel-matches-test-encryption-secret-0123";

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

fn matches(pool: &PgPool, ch: &ClickHouseClient) -> TestResult<ThreatIntelMatches> {
    Ok(ThreatIntelMatches::new(
        ExecutorDeps::new(
            pool.clone(),
            hooked_service(pool)?,
            Arc::new(LocalCacheBackend::new(1024)),
        )
        .with_clickhouse(ch.clone()),
    ))
}

/// A project with what cases, alerts and incidents open with.
async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let p = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{p}', 'Threat intel matches', 'ti-{s}', 1, 'System', now(), now());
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
    Ok(p)
}

/// An enabled list feed; `flags` are its alert, incident, finding and case switches.
async fn seed_feed(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    flags: [bool; 4],
) -> TestResult<Uuid> {
    let feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" (
               "_id", "version", "projectId", "name", "feedType", "listUrl", "isEnabled",
               "minimumConfidence", "indicatorConfidence", "shouldCreateAlert",
               "shouldCreateIncident", "shouldWriteDetectionFinding", "shouldCreateCase",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'list', 'https://lists.example.com/bad.txt', true, 0, 80,
                     $4, $5, $6, $7, 'System', NOW(), NOW())"#,
    )
    .bind(feed_id)
    .bind(project_id)
    .bind(name)
    .bind(flags[0])
    .bind(flags[1])
    .bind(flags[2])
    .bind(flags[3])
    .execute(pool)
    .await?;
    Ok(feed_id)
}

/// One indicator of the feed: `(type, value, confidence, revoked, valid for)`.
async fn seed_indicators(
    ch: &ClickHouseClient,
    project_id: Uuid,
    feed_id: Uuid,
    indicators: &[(&str, &str, i64, bool, Duration)],
) -> TestResult {
    let written_at = Utc::now() - Duration::hours(1);
    let rows: Vec<Value> = indicators
        .iter()
        .map(|(indicator_type, value, confidence, revoked, valid_for)| {
            indicator_row(&IndicatorRow {
                project_id,
                feed_id,
                feed_name: "Known bad",
                stix_id: "list",
                indicator_type,
                indicator_value: value,
                indicator_name: "",
                confidence: *confidence,
                labels: &[],
                valid_from: written_at,
                valid_until: written_at + *valid_for,
                revoked: *revoked,
                version: u64::try_from(written_at.timestamp_millis()).unwrap_or_default(),
                retention_date: written_at + Duration::days(3),
                now: written_at,
            })
        })
        .collect();
    insert_indicator_rows(ch, &rows).await?;
    Ok(())
}

/// A security event that names `observables`, `class_uid` of its class, at `time`.
fn event(project_id: Uuid, observables: &[&str], class_uid: i64, time: DateTime<Utc>) -> Value {
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
        "projectId": project_id.to_string(),
        "primaryEntityId": project_id.to_string(),
        "primaryEntityType": "Unknown",
        "time": format_clickhouse_datetime64(time),
        "eventUid": Uuid::new_v4().to_string(),
        "categoryUid": if class_uid == 2004 { 2 } else { 3 },
        "categoryName": "Identity & Access Management",
        "classUid": class_uid,
        "className": if class_uid == 2004 { "Detection Finding" } else { "Authentication" },
        "activityName": "Logon",
        "severityId": 3,
        "severityName": "Medium",
        "statusName": "Failure",
        "message": format!("Failed password from {}", observables.join(" ")),
        "vendorName": "OpenSSH",
        "productName": "SSH",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": "", "principalHost": "web-01", "principalIp": "", "principalProcess": "",
        "processName": "", "processPath": "", "processCommandLine": "",
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 22, "targetResource": "",
        "observables": observables,
        "traceId": "", "spanId": "", "sessionId": "", "requestOutcome": "",
        "attributes": {},
        "retentionDate": format_clickhouse_datetime(time + Duration::days(30)),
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

async fn count(pool: &PgPool, sql: &str, project_id: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(project_id)
        .fetch_one(pool)
        .await?)
}

/// The Detection Findings the matcher wrote, by indicator value.
async fn findings(ch: &ClickHouseClient, project_id: Uuid) -> TestResult<Vec<(String, String)>> {
    let mut statement = Statement::from_sql(
        "SELECT attributes['oneuptime.threat.indicator_value'] AS value, severityName AS severity FROM ",
    );
    statement.push_identifier(ch.database());
    statement.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement
        .push_sql(" AND classUid = 2004 AND productName = 'OneUptime Threat Intel' ORDER BY value");
    let rows = ch
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let text = |key: &str| {
                row.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            (text("value"), text("severity"))
        })
        .collect())
}

#[tokio::test]
async fn a_check_records_each_matched_indicator_as_the_feed_asks_and_reads_a_window_once(
) -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) =
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?
    else {
        return Ok(());
    };
    let project_id = seed_project(&pool).await?;
    // Alerts, incidents (off unless turned on), findings and cases.
    let feed_id = seed_feed(&pool, project_id, "Known bad", [true, true, true, true]).await?;
    seed_indicators(
        &ch,
        project_id,
        feed_id,
        &[
            ("ipv4-addr", "203.0.113.7", 95, false, Duration::days(2)),
            ("domain-name", "evil.example", 50, false, Duration::days(2)),
            ("ipv4-addr", "198.51.100.0/24", 75, false, Duration::days(2)),
            ("ipv4-addr", "192.0.2.1", 90, true, Duration::days(2)),
            ("ipv4-addr", "192.0.2.2", 90, false, Duration::minutes(30)),
        ],
    )
    .await?;
    let now = Utc::now();
    let recent = now - Duration::minutes(2);
    store_events(
        &ch,
        &[
            event(project_id, &["203.0.113.7", "alice"], 3002, recent),
            event(project_id, &["EVIL.example"], 3002, recent),
            event(project_id, &["198.51.100.23", "bob"], 3002, recent),
            event(project_id, &["::ffff:198.51.100.24"], 3002, recent),
            // Withdrawn, expired, a finding, and before the first window: never matched.
            event(project_id, &["192.0.2.1"], 3002, recent),
            event(project_id, &["192.0.2.2"], 3002, recent),
            event(project_id, &["203.0.113.7"], 2004, recent),
            event(project_id, &["203.0.113.7"], 3002, now - Duration::hours(2)),
        ],
    )
    .await?;

    let matcher = matches(&pool, &ch)?;
    let (projects, feeds, result) = matcher.match_due_feeds(StdDuration::from_secs(60)).await?;
    assert_eq!((projects, feeds), (1, 1));
    assert_eq!(result.matched_indicators, 3);
    assert_eq!(result.total_matches, 4);
    assert_eq!(result.findings_written, 3);

    // An alert and an incident a value, a detection a value through the case ingest.
    let alerts = count(
        &pool,
        r#"SELECT COUNT(*)::bigint FROM "Alert" WHERE "projectId" = $1"#,
        project_id,
    )
    .await?;
    let incidents = count(
        &pool,
        r#"SELECT COUNT(*)::bigint FROM "Incident" WHERE "projectId" = $1"#,
        project_id,
    )
    .await?;
    assert_eq!((alerts, incidents), (3, 3));
    let detections = sqlx::query(
        r#"SELECT "title", "severity", "matchedEvents" FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "source" = 'Threat Intel' ORDER BY "title""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    let titles: Vec<(String, String)> = detections
        .iter()
        .map(|row| Ok((row.try_get("title")?, row.try_get("severity")?)))
        .collect::<Result<_, sqlx::Error>>()?;
    assert_eq!(
        titles,
        vec![
            (
                "Known bad — 198.51.100.0/24".to_string(),
                "High".to_string()
            ),
            (
                "Known bad — 203.0.113.7".to_string(),
                "Critical".to_string()
            ),
            ("Known bad — evil.example".to_string(), "Medium".to_string()),
        ]
    );
    // The range's detection keeps both events behind it, the mapped address's included.
    let range_events = detections
        .first()
        .map(|row| row.try_get::<Option<Value>, _>("matchedEvents"))
        .transpose()?
        .flatten()
        .and_then(|kept| kept.get("events").and_then(Value::as_array).map(Vec::len));
    assert_eq!(range_events, Some(2));

    // The findings, at the severity each indicator's confidence earns.
    assert_eq!(
        findings(&ch, project_id).await?,
        vec![
            ("198.51.100.0/24".to_string(), "High".to_string()),
            ("203.0.113.7".to_string(), "Critical".to_string()),
            ("evil.example".to_string(), "Medium".to_string()),
        ]
    );

    // Risk for the addresses: the value itself, a range's addresses inside it; never a domain.
    let risky: Vec<String> = sqlx::query_scalar(
        r#"SELECT "entityValue" FROM "SecurityEntityRisk" WHERE "projectId" = $1 ORDER BY "entityValue""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        risky,
        vec![
            "198.51.100.23".to_string(),
            "198.51.100.24".to_string(),
            "203.0.113.7".to_string()
        ]
    );

    let feed = sqlx::query(
        r#"SELECT "lastEvaluatedAt", "lastMatchAt", "lastMatchError" FROM "ThreatIntelFeed" WHERE "_id" = $1"#,
    )
    .bind(feed_id)
    .fetch_one(&pool)
    .await?;
    assert!(feed
        .try_get::<Option<DateTime<Utc>>, _>("lastEvaluatedAt")?
        .is_some());
    assert!(feed
        .try_get::<Option<DateTime<Utc>>, _>("lastMatchAt")?
        .is_some());
    assert_eq!(feed.try_get::<Option<String>, _>("lastMatchError")?, None);

    // The next check reads from where this one ended: nothing new, nothing opened again.
    let (_, _, again) = matcher.match_due_feeds(StdDuration::from_secs(60)).await?;
    assert_eq!(again.matched_indicators, 0);
    let alerts = count(
        &pool,
        r#"SELECT COUNT(*)::bigint FROM "Alert" WHERE "projectId" = $1"#,
        project_id,
    )
    .await?;
    assert_eq!(alerts, 3);
    Ok(())
}

#[tokio::test]
async fn a_feed_that_opens_nothing_still_adds_risk_and_records_its_check() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) =
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?
    else {
        return Ok(());
    };
    let project_id = seed_project(&pool).await?;
    let feed_id = seed_feed(
        &pool,
        project_id,
        "Quiet feed",
        [false, false, false, false],
    )
    .await?;
    seed_indicators(
        &ch,
        project_id,
        feed_id,
        &[("ipv4-addr", "203.0.113.9", 80, false, Duration::days(2))],
    )
    .await?;
    store_events(
        &ch,
        &[event(
            project_id,
            &["203.0.113.9"],
            3002,
            Utc::now() - Duration::minutes(1),
        )],
    )
    .await?;
    let (_, _, result) = matches(&pool, &ch)?
        .match_due_feeds(StdDuration::from_secs(60))
        .await?;
    assert_eq!((result.matched_indicators, result.total_matches), (1, 1));
    assert_eq!(
        (
            result.alerts_created,
            result.incidents_created,
            result.findings_written,
            result.cases_opened
        ),
        (0, 0, 0, 0)
    );
    for table in ["Alert", "Incident", "SecurityDetection", "SecurityCase"] {
        let rows = count(
            &pool,
            &format!(r#"SELECT COUNT(*)::bigint FROM "{table}" WHERE "projectId" = $1"#),
            project_id,
        )
        .await?;
        assert_eq!(rows, 0, "{table}");
    }
    assert!(findings(&ch, project_id).await?.is_empty());
    let risky = count(
        &pool,
        r#"SELECT COUNT(*)::bigint FROM "SecurityEntityRisk" WHERE "projectId" = $1 AND "entityValue" = '203.0.113.9'"#,
        project_id,
    )
    .await?;
    assert_eq!(risky, 1);
    let checked: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "lastMatchAt" FROM "ThreatIntelFeed" WHERE "_id" = $1"#)
            .bind(feed_id)
            .fetch_one(&pool)
            .await?;
    assert!(checked.is_some());
    Ok(())
}
