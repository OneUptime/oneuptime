//! Monitor This OneUptime makes a project for the server's own telemetry (#18225): it starts with
//! all that a project somebody makes starts with, and its monitors open alerts.

use axum::http::StatusCode;
use axum::Router;
use chrono::{TimeDelta, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::relation_id;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::alerting_monitors::judged;
use crate::support::{
    compose, composition, image, master_admin_cookie, mounted, on_a_stack_of_its_own, post_json,
    rows_once, Services, TestResult, LIMIT,
};

/// How far back the measured connections go, a point a minute: past the monitor's 10 minutes.
const MINUTES: i64 = 15;

/// A master admin in their browser.
struct Admin<'a> {
    server: &'a Router,
    cookie: String,
}

impl Admin<'_> {
    /// What the server answers to `body` at `path`, asked in `project` where that is one's.
    async fn ask(&self, project: Option<&str>, path: &str, body: Value) -> TestResult<Value> {
        let mut headers = vec![("cookie", self.cookie.as_str())];
        headers.extend(project.map(|project| ("tenantid", project)));
        let answer = post_json(self.server, path, &body, &headers).await?;
        assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
        answer.json()
    }
}

/// How many records each project has of every kind that a project can have.
async fn records_of(pool: &PgPool, projects: [&str; 2]) -> TestResult<Vec<(String, [i64; 2])>> {
    let tables: Vec<String> = sqlx::query_scalar(
        r#"SELECT table_name::text
           FROM information_schema.columns JOIN information_schema.tables USING (table_schema, table_name)
           WHERE table_schema = 'public' AND column_name = 'projectId' AND table_type = 'BASE TABLE'
           ORDER BY 1"#,
    )
    .fetch_all(pool)
    .await?;
    let mut records = Vec::new();
    for table in tables {
        let counted = format!(
            r#"SELECT count(*) FILTER (WHERE "projectId"::text = $1),
                      count(*) FILTER (WHERE "projectId"::text = $2) FROM "{table}""#
        );
        let (one, other): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(counted))
            .bind(projects[0])
            .bind(projects[1])
            .fetch_one(pool)
            .await?;
        records.push((table, [one, other]));
    }
    Ok(records)
}

/// All that a project says of itself, but for what no two of them share, and as what the admin
/// made it: the switch makes it for them.
async fn said_of(pool: &PgPool, project: &str) -> TestResult<Value> {
    let own = r#"SELECT to_jsonb(project) - ARRAY[
                     '_id', 'name', 'slug', 'version', 'createdAt', 'updatedAt', 'lastModifiedAt',
                     'createdByActorType'
                 ] FROM "Project" project WHERE "_id"::text = $1"#;
    Ok(sqlx::query_scalar(own)
        .bind(project)
        .fetch_one(pool)
        .await?)
}

/// The queries of `host` that waited for a connection, as OneUptime sends them: `waiting` tells how
/// many did so many minutes ago.
fn queries_waiting(host: &str, waiting: fn(i64) -> i64) -> TestResult<Value> {
    let attribute =
        |key: &str, value: &str| json!({ "key": key, "value": { "stringValue": value } });
    let mut points = Vec::new();
    for ago in 0..=MINUTES {
        let at = (Utc::now() - TimeDelta::minutes(ago)).timestamp_nanos_opt();
        points.push(json!({
            "timeUnixNano": at.ok_or("no time")?.to_string(),
            "asInt": waiting(ago).to_string(),
            "attributes": [attribute("state", "pending"), attribute("db.pool.role", "primary")],
        }));
    }
    Ok(json!({
        "resource": { "attributes": [attribute("service.name", "worker"), attribute("host.name", host)] },
        "scopeMetrics": [{ "metrics": [{
            "name": "db.client.connection.count",
            "unit": "{connection}",
            "gauge": { "dataPoints": points },
        }] }],
    }))
}

#[test]
fn its_project_starts_with_what_every_project_has_and_its_monitors_open_alerts() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let Some((database, clickhouse)) = fresh_clickhouse_tables(&["MetricItemV3"]).await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        // What this server gives each new project.
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "defaultIncidentRetentionInDays",
                   "defaultAlertRetentionInDays", "defaultTelemetryRetentionInDays")
               VALUES ($1, 1, 365, 90, 45)
               ON CONFLICT ("_id") DO UPDATE SET "defaultIncidentRetentionInDays" = 365,
                   "defaultAlertRetentionInDays" = 90, "defaultTelemetryRetentionInDays" = 45"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        let settings = [("CLICKHOUSE_DATABASE", database.database())];
        let env = services.env(&settings);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let admin = Admin {
            server: &server.router,
            cookie: master_admin_cookie(&pool, &env).await?,
        };

        let turned_on = json!({ "enabled": true });
        let watching = admin.ask(None, "/api/admin/self-monitoring", turned_on);
        let watching = watching.await?;
        let id = |of: &str| {
            watching[of]["id"]
                .as_str()
                .ok_or_else(|| format!("{of}: {watching}"))
        };
        let project = id("project")?;
        let by_hand = json!({ "data": { "name": "Made by hand" } });
        let by_hand = admin.ask(None, "/api/project", by_hand).await?;
        let by_hand = relation_id::read(&by_hand["_id"]).ok_or("the project has no id")?;

        let records = records_of(&pool, [&by_hand, project]).await?;
        let started_with: Vec<_> = records
            .iter()
            .filter(|(_, [by_hand, _])| *by_hand > 0)
            .collect();
        for known in [
            "AlertState",
            "MonitorStatus",
            "TeamMember",
            "UserNotificationSetting",
        ] {
            let is_there = started_with.iter().any(|(table, _)| table == known);
            assert!(is_there, "{known} is not in {started_with:?}");
        }
        let lacks: Vec<_> = started_with
            .iter()
            .filter(|(_, [by_hand, ours])| ours < by_hand)
            .collect();
        assert!(lacks.is_empty(), "made by hand, and ours: {lacks:?}");
        let said = said_of(&pool, project).await?;
        assert_eq!(said, said_of(&pool, &by_hand).await?);
        assert_eq!(said["alertRetentionInDays"], 90, "{said}");

        // Each of its monitors is up from the start.
        let monitors: Vec<(String, String, i64)> = sqlx::query_as(
            r#"SELECT monitor."name", status."name", (
                   SELECT count(*) FROM "MonitorStatusTimeline" event
                   WHERE event."monitorId" = monitor."_id" AND event."monitorStatusId" = status."_id"
               )
               FROM "Monitor" monitor
               JOIN "MonitorStatus" status ON status."_id" = monitor."currentMonitorStatusId"
               WHERE monitor."projectId"::text = $1 ORDER BY 1"#,
        )
        .bind(project)
        .fetch_all(&pool)
        .await?;
        let made = [
            "OneUptimeCriticalJobFailing",
            "OneUptimeCronFailing",
            "OneUptimeDatabaseConnectionsWaiting",
            "OneUptimeEventLoopLagHigh",
            "OneUptimeQueueBacklogGrowing",
            "OneUptimeServerErrors",
        ];
        let made = made.map(|name| (name.to_string(), "Operational".to_string(), 1_i64));
        assert_eq!(monitors, made);

        // Its key takes in the server's own metrics: the queries of one process wait all the while,
        // those of another did for a moment.
        let key = format!(
            "/api/telemetry-ingestion-key/{}/get-item",
            id("ingestionKey")?
        );
        let secret = json!({ "select": { "secretKey": true } });
        let key = admin.ask(Some(project), &key, secret).await?;
        let key = relation_id::read(&key["secretKey"]).ok_or("the admin is not shown the key")?;
        let sent = json!({ "resourceMetrics": [
            queries_waiting("worker-1", |_| 4)?,
            queries_waiting("worker-2", |ago| if ago == 3 { 4 } else { 0 })?,
        ] });
        let token = [("x-oneuptime-token", key.as_str())];
        let taken = post_json(&server.router, "/otlp/v1/metrics", &sent, &token).await?;
        assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
        let metric = "db.client.connection.count";
        let points = format!("SELECT value FROM MetricItemV3 WHERE name = '{metric}'");
        rows_once(&clickhouse, &points, 2 * (usize::try_from(MINUTES)? + 1)).await?;
        // A monitor finds the metric once the project lists it.
        let listed = async {
            let listed =
                r#"SELECT count(*) FROM "MetricType" WHERE "projectId"::text = $1 AND "name" = $2"#;
            loop {
                let listed = sqlx::query_scalar::<_, i64>(listed)
                    .bind(project)
                    .bind(metric);
                if listed.fetch_one(&pool).await? > 0 {
                    return TestResult::Ok(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(LIMIT, listed).await??;

        let worker = composition(&services, &settings).await?;
        let monitor = r#"SELECT "_id" FROM "Monitor" WHERE "projectId"::text = $1
                         AND "name" = 'OneUptimeDatabaseConnectionsWaiting'"#;
        let monitor: Uuid = sqlx::query_scalar(monitor)
            .bind(project)
            .fetch_one(&pool)
            .await?;
        judged(monitor, &worker).await?;
        let alerts: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT "title", "description" FROM "Alert" WHERE "projectId"::text = $1"#,
        )
        .bind(project)
        .fetch_all(&pool)
        .await?;
        let [(title, description)] = alerts.as_slice() else {
            return Err(format!("one alert was to be opened: {alerts:?}").into());
        };
        assert_eq!(
            title,
            "Queries wait for a database connection. - Db Pool Role: primary | Job: worker | Pod: worker-1"
        );
        let waits = "Queries in worker-1 wait for a Postgres connection (primary pool)";
        assert!(description.starts_with(waits), "{description}");
        let guide = "/docs/self-hosted/monitor-oneuptime#oneuptimedatabaseconnectionswaiting";
        assert!(description.ends_with(guide), "{description}");
        Ok(())
    })
}
