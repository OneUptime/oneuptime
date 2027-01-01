//! Security events sent to a whole server (#16971): the guide's own request is found by the
//! guide's own rule, belongs to the source it names, and is marked by the project's threat
//! intelligence; and the events an earlier build kept for 30 days stay as long as their project
//! keeps them.

use axum::http::StatusCode;
use chrono::{Duration, Utc};
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_cache::CacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::threat_intel::indicator_rows::{
    indicator_row, insert_indicator_rows, IndicatorRow,
};
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    compose, composition, image, mounted, on_a_stack_of_its_own, post_json, rows_once, Services,
    TestResult, LIMIT,
};

const ENCRYPTION_SECRET: &str = concat!("security-events-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("security-events-", "cluster-0123456789");

const GUIDE: &str = include_str!(
    "../../../../../packages/App/FeatureSet/Docs/Content/en/telemetry/security-events.md"
);

/// The code of the guide between `opening` and `closing`.
fn from_the_guide(opening: &str, closing: &str) -> TestResult<&'static str> {
    let (_, rest) = GUIDE.split_once(opening).ok_or("not in the guide")?;
    let (code, _) = rest.split_once(closing).ok_or("not closed in the guide")?;
    Ok(code)
}

/// The body the guide's request of this tab sends.
fn guide_request(tab: &str) -> TestResult<Value> {
    let request = from_the_guide(&format!("@tab {tab}\n```bash\n"), "\n```")?;
    let (_, body) = request.split_once("-d '").ok_or("no body")?;
    Ok(serde_json::from_str(body.trim_end_matches('\''))?)
}

/// A project with an ingestion key and what a case of its Security needs; the key in plain text.
async fn project(pool: &PgPool) -> TestResult<(Uuid, String)> {
    let project = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ('{project}', 'Shop', 'shop-{slug}', 1);
           INSERT INTO "SecurityCaseStatus" ("projectId", "name", "slug", "color", "order", "isNewStatus", "isClosedStatus", "version")
           VALUES ('{project}', 'New', 'new-{slug}', '#ef4444', 1, true, false, 1),
                  ('{project}', 'Closed', 'closed-{slug}', '#16a34a', 4, false, true, 1);
           INSERT INTO "SecurityCasePriority" ("projectId", "name", "slug", "color", "order", "isHighPriority", "version")
           VALUES ('{project}', 'High', 'high-{slug}', '#f97316', 2, true, 1);"#,
        slug = project.simple()
    )))
    .execute(pool)
    .await?;
    let key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           ("version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES (1, $1, 'SIEM', $2, $3, 'Server', true)"#,
    )
    .bind(project)
    .bind(ou_crypto::encrypt(&key, ENCRYPTION_SECRET))
    .bind(ou_crypto::legacy_hash_bare(&key, ENCRYPTION_SECRET))
    .execute(pool)
    .await?;
    Ok((project, key))
}

/// Indicators of one feed of the project's: each value and how sure the feed is of it.
async fn indicators(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    values: &[(&str, i64)],
) -> TestResult {
    let now = Utc::now();
    let rows: Vec<Value> = values
        .iter()
        .map(|(value, confidence)| {
            indicator_row(&IndicatorRow {
                project_id,
                feed_id: project_id,
                feed_name: "Known bad",
                stix_id: &format!("indicator--{value}"),
                indicator_type: "ipv4-addr",
                indicator_value: value,
                indicator_name: "",
                confidence: *confidence,
                labels: &[],
                valid_from: now - Duration::hours(1),
                valid_until: now + Duration::days(2),
                revoked: false,
                version: 1,
                retention_date: now + Duration::days(3),
                now,
            })
        })
        .collect();
    insert_indicator_rows(clickhouse, &rows).await?;
    Ok(())
}

#[test]
fn the_guides_request_is_found_by_the_guides_rule_and_marked_by_threat_intelligence() -> TestResult
{
    on_a_stack_of_its_own(the_guides_request_is_found_on_its_stack)
}

async fn the_guides_request_is_found_on_its_stack() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let tables = ["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"];
    let Some((database, clickhouse)) = fresh_clickhouse_tables(&tables).await? else {
        return Ok(());
    };
    let settings = [
        ("CLICKHOUSE_DATABASE", database.database()),
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ("ONEUPTIME_SECRET", CLUSTER_KEY),
    ];
    let pool = services.db.connect().await?;
    let (project_id, key) = project(&pool).await?;
    let rule = from_the_guide("```yaml title=\"failed-logon-burst.yml\"\n", "\n```")?;
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("version", "projectId", "name", "sigmaRuleYaml",
               "groupByField", "shouldCreateAlert", "shouldWriteDetectionFinding")
           VALUES (1, $1, 'Failed logon burst', $2, 'principalIp', false, false)"#,
    )
    .bind(project_id)
    .bind(rule)
    .execute(&pool)
    .await?;
    // The feed they are of, as the server's jobs let go of the indicators of a feed that is gone.
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" ("_id", "version", "projectId", "name", "isEnabled")
           VALUES ($1, 1, $1, 'Known bad', false)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    indicators(
        &clickhouse,
        project_id,
        &[("203.0.113.7", 80), ("198.51.100.0/24", 60)],
    )
    .await?;

    let files = image()?;
    let server = compose(&services.env(&settings), files.path(), Vec::new()).await?;
    mounted(&server).await?;
    let path = "/security-events/v1/ingest";
    let token = ("x-oneuptime-token", key.as_str());
    let elsewhere = json!([
        { "message": "from the range", "src_ip": "198.51.100.23" },
        { "message": "from nowhere known", "src_ip": "192.0.2.4" },
    ]);
    let sent = Utc::now();
    for (path, body, headers, ingested) in [
        (
            format!("{path}?format=ocsf"),
            guide_request("OCSF")?,
            vec![token, ("x-oneuptime-service-name", "my-security-source")],
            1,
        ),
        (
            path.to_string(),
            guide_request("Generic JSON")?,
            vec![token],
            1,
        ),
        (path.to_string(), elsewhere, vec![token], 2),
    ] {
        let answer = post_json(&server.router, &path, &body, &headers).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        assert_eq!(answer.json()?, json!({ "ingested": ingested }));
    }
    // A range of a length that none of the project's had marks what is sent from then on.
    indicators(&clickhouse, project_id, &[("192.0.2.64/28", 70)]).await?;
    let since = json!([{ "message": "from a range stored since", "src_ip": "192.0.2.70" }]);
    let answer = post_json(&server.router, path, &since, &[token]).await?;
    assert_eq!(answer.json()?, json!({ "ingested": 1 }));

    let rows = rows_once(
        &clickhouse,
        "SELECT message, className, severityName, statusName, principalUser, principalHost, primaryEntityId,
                attributes['threat.matched'] AS matched, attributes['threat.feed'] AS feed,
                attributes['threat.indicator_value'] AS indicator, attributes['threat.confidence'] AS confidence
         FROM SecurityEventItemV1 ORDER BY message",
        5,
    )
    .await?;
    let sources: Vec<(String, String)> =
        sqlx::query_as(r#"SELECT "_id"::text, "name" FROM "Service" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_all(&pool)
            .await?;
    let read: Vec<Value> = rows
        .iter()
        .map(|row| {
            let source = sources
                .iter()
                .find(|(id, _)| row["primaryEntityId"] == **id);
            json!([
                row["message"],
                row["className"],
                row["severityName"],
                row["statusName"],
                row["principalUser"],
                row["principalHost"],
                source.map(|(_, name)| name),
                [
                    &row["matched"],
                    &row["feed"],
                    &row["indicator"],
                    &row["confidence"]
                ],
            ])
        })
        .collect();
    let known = json!(["true", "Known bad", "203.0.113.7", "80"]);
    assert_eq!(
        read,
        [
            json!([
                "12 failed SSH logins in 60s",
                "Ssh Brute Force",
                "High",
                "",
                "root",
                "web-01",
                "Security Events",
                known
            ]),
            json!([
                "Failed logon for alice",
                "Authentication",
                "High",
                "Failure",
                "alice",
                "laptop-alice",
                "my-security-source",
                known
            ]),
            json!([
                "from a range stored since",
                "Base Event",
                "Unknown",
                "",
                "",
                "",
                "Security Events",
                ["true", "Known bad", "192.0.2.64/28", "70"]
            ]),
            json!([
                "from nowhere known",
                "Base Event",
                "Unknown",
                "",
                "",
                "",
                "Security Events",
                ["", "", "", ""]
            ]),
            json!([
                "from the range",
                "Base Event",
                "Unknown",
                "",
                "",
                "",
                "Security Events",
                ["true", "Known bad", "198.51.100.0/24", "60"]
            ]),
        ]
    );

    let app = composition(&services, &settings).await?;
    // Every server hears of the range through the cache they share.
    let told = format!("threat-intel-range-lengths-generation-{project_id}");
    assert!(app.datastores.app_cache().get(&told).await?.is_some());
    let deps = ExecutorDeps::new(
        pool.clone(),
        app.database.service(),
        app.datastores.app_cache(),
    )
    .with_clickhouse(clickhouse);
    // Rules go no further than the servers say is stored. The one that took these events in ends,
    // and its word with it, so that the rule can be run as of two minutes from now.
    let limit = std::time::Duration::from_secs(2);
    server.routes.drain_background_tasks(limit).await;
    sqlx::query(r#"DELETE FROM "ou_stored_telemetry""#)
        .execute(&pool)
        .await?;
    // The first run of a rule judges the minute that arrived up to two minutes before it.
    let run = evaluate_due_detection_rules(&deps, sent + Duration::seconds(170), LIMIT).await?;
    assert_eq!(
        (run.rules_failed, run.detections_created, run.cases_opened),
        (0, 1, 1),
        "{run:?}"
    );
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn events_an_earlier_build_kept_for_30_days_stay_as_long_as_their_project_keeps_them(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((_database, clickhouse)) = fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?
    else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let (year, quarter, default, longest) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let now = Utc::now();
    let mut events = String::new();
    for (project, days, config) in [
        (
            year,
            None,
            Some(json!({ "securityEvents": { "default": 365 } })),
        ),
        (quarter, Some(90), None),
        (default, Some(15), None),
        (longest, Some(100_000), None),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "defaultTelemetryRetentionInDays", "telemetryRetentionConfig")
               VALUES ($1, 'Kept', $2, 1, COALESCE($3, 15), $4)"#,
        )
        .bind(project)
        .bind(format!("kept-{}", project.simple()))
        .bind(days)
        .bind(config)
        .execute(&pool)
        .await?;
        // As that build filed them, and as every other event is filed.
        for (entity, entity_type) in [(project, "Service"), (Uuid::new_v4(), "OpenTelemetry")] {
            let event = json!({
                "_id": Uuid::now_v7().to_string(),
                "projectId": project.to_string(),
                "primaryEntityId": entity.to_string(),
                "primaryEntityType": entity_type,
                "time": format_clickhouse_datetime64(now),
                "createdAt": format_clickhouse_datetime(now),
                "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
            });
            events.push_str(&format!("{event}\n"));
        }
    }
    clickhouse
        .insert_json_each_row_bytes("SecurityEventItemV1Local", events.as_bytes())
        .await?;
    // What one of them keeps of each type cannot be read: it keeps its 15 days.
    sqlx::query(
        r#"UPDATE "Project" SET "telemetryRetentionConfig" = '{"securityEvents": 1e400}' WHERE "_id" = $1"#,
    )
    .bind(default)
    .execute(&pool)
    .await?;

    let env = services.env(&[]);
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        None,
        &env,
        ENCRYPTION_SECRET.to_string(),
        None,
    );
    runner
        .run_domain_migration("Repair:SecurityEventsKeptAsLongAsTheirProject")
        .await?;
    rows_once(
        &clickhouse,
        "SELECT mutation_id FROM system.mutations WHERE database = currentDatabase() AND is_done",
        1,
    )
    .await?;

    let kept = rows_once(
        &clickhouse,
        "SELECT projectId, primaryEntityType AS filed, toUInt32(dateDiff('day', createdAt, retentionDate)) AS days
         FROM SecurityEventItemV1Local WHERE days != 30 ORDER BY days",
        3,
    )
    .await?;
    assert_eq!(
        kept,
        [(quarter, 90), (year, 365), (longest, 3_650)].map(|(project, days)| {
            json!({ "projectId": project.to_string(), "filed": "Service", "days": days })
        })
    );
    // ClickHouse deletes them by the new date.
    let parts = rows_once(
        &clickhouse,
        "SELECT toUInt32(dateDiff('day', now(), max(delete_ttl_info_max))) AS days FROM system.parts
         WHERE database = currentDatabase() AND table = 'SecurityEventItemV1Local' AND active",
        1,
    )
    .await?;
    assert!(parts[0]["days"].as_u64() > Some(3_600), "{parts:?}");
    pool.close().await;
    Ok(())
}
