//! `ThreatIntel:MatchThreatIntelIndicators` on the test PostgreSQL and ClickHouse, as Node's
//! `ThreatIntelMatcher` checks a feed: the window's events joined against the feed's active
//! indicators - an exact value, an address inside a range (an IPv4-mapped one included), a
//! withdrawn or expired indicator and a Detection Finding never - and each match recorded as the
//! feed asks: an alert, an incident, a Detection Finding, a case through the case ingest with the
//! events behind it, and risk for the addresses it names. A window is checked once, and what its
//! events name is looked up: the feed is not read for it.

// An event row is one `json!` of every column.
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    QuerySettings, Statement,
};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::threat_intel::indicator_matches::{
    find_indicator_matches, find_indicator_matches_across_feed, IndicatorMatchGroup,
    WINDOW_LOOKUP_VALUES,
};
use ou_domain_platform::threat_intel::indicator_rows::{
    indicator_row, insert_indicator_rows, IndicatorRow, INDICATOR_TABLE,
};
use ou_domain_platform::threat_intel::matcher::ThreatIntelMatches;
use ou_domain_platform::threat_intel::range_lengths::{self, RangeLengths};
use ou_telemetry::cache_generations::SHARED_READ_TTL;
use ou_telemetry::security_event_rows::SETUP_TEST_PRODUCT_NAME;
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

pub(crate) fn matches(pool: &PgPool, ch: &ClickHouseClient) -> TestResult<ThreatIntelMatches> {
    Ok(ThreatIntelMatches::new(deps_of(pool, ch)?))
}

fn deps_of(pool: &PgPool, ch: &ClickHouseClient) -> TestResult<ExecutorDeps> {
    let cache = Arc::new(LocalCacheBackend::new(1024));
    Ok(ExecutorDeps::new(pool.clone(), hooked_service(pool)?, cache).with_clickhouse(ch.clone()))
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
pub(crate) async fn seed_feed(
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

/// The feed's indicators as they are stored, each `(type, value, confidence, revoked, valid for)`.
fn indicator_rows(
    project_id: Uuid,
    feed_id: Uuid,
    indicators: &[(&str, &str, i64, bool, Duration)],
) -> Vec<Value> {
    let written_at = Utc::now() - Duration::hours(1);
    indicators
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
        .collect()
}

/// The feed's indicators, stored as a poll stores them.
pub(crate) async fn seed_indicators(
    ch: &ClickHouseClient,
    project_id: Uuid,
    feed_id: Uuid,
    indicators: &[(&str, &str, i64, bool, Duration)],
) -> TestResult {
    insert_indicator_rows(ch, &indicator_rows(project_id, feed_id, indicators)).await?;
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

async fn store(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

async fn store_events(ch: &ClickHouseClient, rows: &[Value]) -> TestResult {
    store(ch, "SecurityEventItemV1", rows).await
}

/// The reads of the indicators so far, in their order: the rows each read, and its text.
async fn reads_of_indicators(ch: &ClickHouseClient) -> TestResult<Vec<(u64, String)>> {
    ch.execute("SYSTEM FLUSH LOGS query_log").await?;
    let read = ch
        .execute(&format!(
            "SELECT toString(read_rows) AS rows, query FROM system.query_log \
             WHERE event_date >= yesterday() AND current_database = '{}' \
             AND type = 'QueryFinish' AND is_initial_query AND query_kind = 'Select' \
             AND query LIKE '%ThreatIntelIndicatorItemV1%' AND query NOT LIKE '%query_log%' \
             ORDER BY event_time_microseconds FORMAT JSONEachRow",
            ch.database()
        ))
        .await?;
    read.lines()
        .map(|line| {
            let row: Value = serde_json::from_str(line)?;
            let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
            Ok((text("rows").parse::<u64>()?, text("query").to_string()))
        })
        .collect()
}

/// Each match, by its value: the value, how sure the feed is, its events and, of a range, the
/// addresses they named.
fn by_value(groups: Vec<IndicatorMatchGroup>) -> Vec<(String, f64, u64, Vec<String>)> {
    let mut matches: Vec<_> = groups
        .into_iter()
        .map(|group| {
            let mut addresses = group.range_addresses.unwrap_or_default();
            addresses.sort();
            (
                group.indicator_value,
                group.confidence,
                group.match_count,
                addresses,
            )
        })
        .collect();
    matches.sort_by(|a, b| a.0.cmp(&b.0));
    matches
}

async fn count(pool: &PgPool, sql: &str, project_id: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(project_id)
        .fetch_one(pool)
        .await?)
}

/// The Detection Findings the matcher wrote, by indicator value.
pub(crate) async fn findings(
    ch: &ClickHouseClient,
    project_id: Uuid,
) -> TestResult<Vec<(String, String)>> {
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

/// While the server opens no alerts, or no incidents, by itself, a feed's findings and its case are
/// as ever, and its next check that still matches opens what was held back (#20674).
#[tokio::test]
async fn a_feed_that_still_matches_opens_its_records_once_the_server_opens_them_again() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"];
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project_id = seed_project(&pool).await?;
    let feed_id = seed_feed(&pool, project_id, "Known bad", [true; 4]).await?;
    let address = "203.0.113.7";
    let indicator = ("ipv4-addr", address, 95, false, Duration::days(2));
    seed_indicators(&ch, project_id, feed_id, &[indicator]).await?;
    let recent = Utc::now() - Duration::minutes(2);
    store_events(&ch, &[event(project_id, &[address], 3002, recent)]).await?;

    let no_alerts = ("DISABLE_AUTOMATIC_ALERT_CREATION", "true");
    let no_incidents = ("DISABLE_AUTOMATIC_INCIDENT_CREATION", "true");
    for (settings, alerts, incidents) in [
        (vec![no_alerts, no_incidents], 0, 0),
        (vec![no_incidents], 1, 0),
        (vec![no_alerts], 1, 1),
    ] {
        let deps = deps_of(&pool, &ch)?.with_env(EnvSource::from_pairs(settings));
        let matcher = ThreatIntelMatches::new(deps);
        let (_, _, result) = matcher.match_due_feeds(StdDuration::from_secs(60)).await?;
        assert_eq!((result.matched_indicators, result.findings_written), (1, 1));
        for (table, expected) in [
            ("Alert", alerts),
            ("Incident", incidents),
            ("SecurityCase", 1),
        ] {
            let sql = format!(r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1"#);
            assert_eq!(count(&pool, &sql, project_id).await?, expected, "{table}");
        }
        // The next check reads the same events.
        sqlx::query(r#"UPDATE "ThreatIntelFeed" SET "lastEvaluatedAt" = NULL WHERE "_id" = $1"#)
            .bind(feed_id)
            .execute(&pool)
            .await?;
    }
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

#[tokio::test]
async fn a_check_looks_up_what_its_window_names_and_finds_what_the_whole_feed_holds() -> TestResult
{
    let Some((_ch_db, ch)) =
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?
    else {
        return Ok(());
    };
    let (project_id, feed_id) = (Uuid::new_v4(), Uuid::new_v4());
    let days = Duration::days(2);
    // 300,000 domains, and what the events name of them and beside them.
    ch.execute(&format!(
        "INSERT INTO ThreatIntelIndicatorItemV1Local (_id, createdAt, projectId, feedId, feedName, \
         stixId, indicatorType, indicatorValue, indicatorName, confidence, stixLabels, \
         validFrom, validUntil, revoked, version, retentionDate) \
         SELECT toString(generateUUIDv4()), now(), '{project_id}', '{feed_id}', 'Known bad', \
         'list', 'domain-name', concat('host-', toString(number), '.example'), '', 80, [], \
         now() - INTERVAL 1 HOUR, now() + INTERVAL 2 DAY, false, 1, now() + INTERVAL 3 DAY \
         FROM numbers(300000)"
    ))
    .await?;
    seed_indicators(
        &ch,
        project_id,
        feed_id,
        &[
            ("ipv4-addr", "203.0.113.7", 95, false, days),
            ("domain-name", "evil.example", 50, false, days),
            ("ipv4-addr", "198.51.100.0/24", 75, false, days),
            ("ipv4-addr", "198.51.100.16/28", 90, false, days),
            ("ipv6-addr", "2001:db8::/32", 60, false, days),
            ("ipv4-addr", "192.0.2.1", 90, true, days),
            ("ipv4-addr", "192.0.2.2", 90, false, Duration::minutes(30)),
        ],
    )
    .await?;
    // Another feed's indicator is not this one's.
    let other = [("ipv4-addr", "192.0.2.3", 99, false, days)];
    seed_indicators(&ch, project_id, Uuid::new_v4(), &other).await?;
    let now = Utc::now();
    let recent = now - Duration::minutes(2);
    let two_hours_ago = now - Duration::hours(2);
    // What **Send a test attack** stores is no feed's to match.
    let named_by_a_test = ["203.0.113.7", "198.51.100.77", "host-8.example"];
    let mut of_a_test = event(project_id, &named_by_a_test, 3002, recent);
    of_a_test["productName"] = json!(SETUP_TEST_PRODUCT_NAME);
    store_events(
        &ch,
        &[
            of_a_test,
            event(project_id, &["203.0.113.7", "alice"], 3002, recent),
            event(project_id, &["203.0.113.7", "host-7.example"], 3002, recent),
            event(project_id, &["EVIL.example"], 3002, recent),
            event(
                project_id,
                &["198.51.100.23", "198.51.100.24", "bob"],
                3002,
                recent,
            ),
            event(project_id, &["::ffff:198.51.100.200"], 3002, recent),
            event(project_id, &["198.51.100.0/24"], 3002, recent),
            event(project_id, &["2001:DB8:0:0::9"], 3002, recent),
            event(
                project_id,
                &["192.0.2.1", "192.0.2.2", "192.0.2.3"],
                3002,
                recent,
            ),
            event(project_id, &["203.0.113.7"], 2004, recent),
            event(project_id, &["203.0.113.7"], 3002, two_hours_ago),
        ],
    )
    .await?;

    let ids = (project_id, feed_id);
    let window = (now - Duration::minutes(15), now);
    let named = by_value(find_indicator_matches(&ch, ids, window, 100).await?);
    let addresses =
        |list: &[&str]| -> Vec<String> { list.iter().map(|text| (*text).to_string()).collect() };
    assert_eq!(
        named,
        [
            (
                "198.51.100.0/24".to_string(),
                75.0,
                3,
                addresses(&["198.51.100.200", "198.51.100.23", "198.51.100.24"])
            ),
            (
                "198.51.100.16/28".to_string(),
                90.0,
                1,
                addresses(&["198.51.100.23", "198.51.100.24"])
            ),
            (
                "2001:db8::/32".to_string(),
                60.0,
                1,
                addresses(&["2001:db8::9"])
            ),
            ("203.0.113.7".to_string(), 95.0, 2, Vec::new()),
            ("evil.example".to_string(), 50.0, 1, Vec::new()),
            ("host-7.example".to_string(), 80.0, 1, Vec::new()),
        ]
    );
    let of_the_whole_feed = find_indicator_matches_across_feed(&ch, ids, window, 100).await?;
    assert_eq!(named, by_value(of_the_whole_feed));

    // The next check reads what the window names of the feed, and not the feed.
    let earlier = reads_of_indicators(&ch).await?.len();
    find_indicator_matches(&ch, ids, window, 100).await?;
    let reads = reads_of_indicators(&ch).await?;
    assert!(reads.len() > earlier);
    for (rows, query) in reads.iter().skip(earlier) {
        assert!(query.contains("indicatorValue IN"), "{query}");
        assert!(*rows < 100_000, "{rows} rows: {query}");
    }
    // Where the window's events name nothing, nothing of it is read.
    let quiet = (now - Duration::days(3), now - Duration::days(2));
    let none = find_indicator_matches(&ch, ids, quiet, 100).await?;
    assert!(none.is_empty(), "{none:?}");
    assert_eq!(reads_of_indicators(&ch).await?.len(), reads.len());
    Ok(())
}

#[tokio::test]
async fn a_window_that_names_more_than_a_check_looks_up_is_matched_against_the_whole_feed(
) -> TestResult {
    let Some((_ch_db, ch)) =
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?
    else {
        return Ok(());
    };
    let (project_id, feed_id) = (Uuid::new_v4(), Uuid::new_v4());
    let days = Duration::days(2);
    seed_indicators(
        &ch,
        project_id,
        feed_id,
        &[
            ("domain-name", "evil.example", 50, false, days),
            ("ipv4-addr", "198.51.100.0/24", 75, false, days),
        ],
    )
    .await?;
    let now = Utc::now();
    let recent = now - Duration::minutes(2);
    let mut events: Vec<Value> = (0..=WINDOW_LOOKUP_VALUES / 1000)
        .map(|event_number| {
            let names: Vec<String> = (0..1000)
                .map(|name| format!("user-{event_number}-{name}"))
                .collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            event(project_id, &names, 3002, recent)
        })
        .collect();
    let named = ["evil.example", "198.51.100.23"];
    events.push(event(project_id, &named, 3002, recent));
    store_events(&ch, &events).await?;

    let window = (now - Duration::minutes(15), now);
    let matches = find_indicator_matches(&ch, (project_id, feed_id), window, 100).await?;
    assert_eq!(
        by_value(matches),
        [
            (
                "198.51.100.0/24".to_string(),
                75.0,
                1,
                vec!["198.51.100.23".to_string()]
            ),
            ("evil.example".to_string(), 50.0, 1, Vec::new()),
        ]
    );
    let reads = reads_of_indicators(&ch).await?;
    assert!(!reads
        .iter()
        .any(|(_, query)| query.contains("indicatorValue IN")));
    Ok(())
}

#[tokio::test]
async fn a_range_of_a_new_length_is_matched_from_the_next_check_whichever_server_stored_it(
) -> TestResult {
    let Some((_ch_db, ch)) =
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?
    else {
        return Ok(());
    };
    let shared = Arc::new(LocalCacheBackend::new(1024));
    range_lengths::install(shared.clone(), shared.clone());
    let (project_id, feed_id) = (Uuid::new_v4(), Uuid::new_v4());
    let range = |value: &'static str| [("ipv4-addr", value, 75, false, Duration::days(2))];
    seed_indicators(&ch, project_id, feed_id, &range("198.51.100.0/24")).await?;
    let now = Utc::now();
    let named = ["198.51.100.7", "203.0.113.9", "192.0.2.9"];
    let recent = now - Duration::minutes(2);
    store_events(&ch, &[event(project_id, &named, 3002, recent)]).await?;
    let window = (now - Duration::minutes(15), now);
    let check = || async {
        let groups = find_indicator_matches(&ch, (project_id, feed_id), window, 100).await?;
        let values = by_value(groups).into_iter().map(|found| found.0);
        TestResult::Ok(values.collect::<Vec<String>>())
    };
    let reads_of_lengths = || async {
        let reads = reads_of_indicators(&ch).await?;
        let of_lengths = |(_, query): &&(u64, String)| query.starts_with("SELECT DISTINCT");
        TestResult::Ok(reads.iter().filter(of_lengths).count())
    };

    // The lengths of the feed's ranges are read once, not by every check.
    assert_eq!(check().await?, ["198.51.100.0/24"]);
    assert_eq!(check().await?, ["198.51.100.0/24"]);
    assert_eq!(reads_of_lengths().await?, 1);

    seed_indicators(&ch, project_id, feed_id, &range("203.0.113.0/28")).await?;
    assert_eq!(check().await?, ["198.51.100.0/24", "203.0.113.0/28"]);

    // Another server stores one, and says so in the cache they share.
    let stored = indicator_rows(project_id, feed_id, &range("192.0.2.0/26"));
    store(&ch, INDICATOR_TABLE, &stored).await?;
    RangeLengths::new(shared, None).stored(&stored).await;
    tokio::time::sleep(SHARED_READ_TTL + StdDuration::from_millis(100)).await;
    assert_eq!(
        check().await?,
        ["192.0.2.0/26", "198.51.100.0/24", "203.0.113.0/28"]
    );
    assert_eq!(reads_of_lengths().await?, 3);
    Ok(())
}
