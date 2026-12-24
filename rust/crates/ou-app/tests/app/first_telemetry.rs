//! A project's first telemetry is what somebody sends it, not what OneUptime measures in it
//! itself (#17124): the Welcome card and Setup health say so, and the mark an earlier build set
//! for its own metrics is taken back.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_pg::relation_id;
use ou_jobs::EnqueueJob;
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use ou_workers::queues::QueueName;
use ou_workers::{PgQueueBackend, WorkerQueueBackend};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    compose, get, image, mounted, on_a_stack_of_its_own, post_json, rows_once, signed_in_owner,
    Services, TestResult, LIMIT,
};

const REPAIR: &str = "Repair:OwnMeasurementsAreNobodysFirstMetrics";
const ENCRYPTION_SECRET: &str = concat!("first-telemetry-", "encryption-0123456789");
const REGISTER_PROBE_KEY: &str = concat!("probe-registration-", "c3d4e5f6a7b8c9d0e1f2");
const PROBE_KEY: &str = concat!("probe-own-", "7b6a5c4d3e2f1a0b9c8d");

/// A project's owner, signed in to a whole server.
struct Owner<'a> {
    router: &'a Router,
    pool: &'a PgPool,
    headers: Vec<(&'a str, &'a str)>,
}

impl Owner<'_> {
    /// Makes a record, and answers its ID.
    async fn makes(&self, kind: &str, data: Value) -> TestResult<String> {
        let path = format!("/api/{kind}");
        let sent = json!({ "data": data });
        let made = post_json(self.router, &path, &sent, &self.headers).await?;
        assert_eq!(made.status, StatusCode::OK, "{path}: {}", made.body);
        Ok(relation_id::read(&made.json()?["_id"]).ok_or("the record has no ID")?)
    }

    async fn reads(&self, path: &str) -> TestResult<Value> {
        let answer = get(self.router, path, &self.headers).await?;
        assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
        answer.json()
    }

    /// Which steps of the Welcome card are done.
    async fn steps(&self) -> TestResult<BTreeMap<String, bool>> {
        let card = self.reads("/api/welcome-checklist").await?;
        let steps = card["steps"].as_array().ok_or("no steps")?;
        Ok(steps
            .iter()
            .map(|step| {
                (
                    step["step"].as_str().unwrap_or_default().to_string(),
                    step["isDone"] == json!(true),
                )
            })
            .collect())
    }

    /// Whether Setup health says that telemetry arrives and no monitor watches it.
    async fn is_told_to_watch_telemetry(&self) -> TestResult<bool> {
        let health = self.reads("/api/setup-health?refresh=true").await?;
        let findings = health["findings"].as_array().ok_or("no findings")?;
        Ok(findings
            .iter()
            .any(|finding| finding["check"] == "telemetry_not_watched"))
    }

    /// What telemetry the project is marked to have received, and since when.
    async fn received(&self, project: &str) -> TestResult<Vec<(String, DateTime<Utc>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "milestone", "reachedAt" FROM "ProjectMilestone"
               WHERE "projectId" = $1::uuid
                 AND "milestone" ~ '^first_(logs|traces|metrics|exceptions|profiles|llm_calls)_received$'"#,
        )
        .bind(project)
        .fetch_all(self.pool)
        .await?)
    }
}

/// A key to send the project telemetry with.
async fn telemetry_key(pool: &PgPool, project: &str) -> TestResult<String> {
    let key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           ("version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES (1, $1::uuid, 'Servers', $2, $3, 'Server', true)"#,
    )
    .bind(project)
    .bind(ou_crypto::encrypt(&key, ENCRYPTION_SECRET))
    .bind(ou_crypto::legacy_hash_bare(&key, ENCRYPTION_SECRET))
    .execute(pool)
    .await?;
    Ok(key)
}

#[test]
fn what_oneuptime_measures_itself_is_not_a_projects_first_telemetry() -> TestResult {
    on_a_stack_of_its_own(own_measurements_then_a_metric_on_their_stack)
}

async fn own_measurements_then_a_metric_on_their_stack() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let tables = [
        "MetricItemV3",
        "MutableMetricItem",
        "MonitorLogV4",
        "SloHistory",
    ];
    let Some((database, clickhouse)) = fresh_clickhouse_tables(&tables).await? else {
        return Ok(());
    };
    let env = services.env(&[
        ("CLICKHOUSE_DATABASE", database.database()),
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ("REGISTER_PROBE_KEY", REGISTER_PROBE_KEY),
    ]);
    let pool = services.db.connect().await?;
    let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), Uuid::new_v4()).await?;
    let files = image()?;
    let server = compose(&env, files.path(), Vec::new()).await?;
    mounted(&server).await?;
    let router = &server.router;

    let registration = json!({
        "registerProbeKey": REGISTER_PROBE_KEY, "probeKey": PROBE_KEY, "probeName": "Berlin",
    });
    let probe = post_json(router, "/probe-ingest/register", &registration, &[]).await?;
    assert_eq!(probe.status, StatusCode::OK, "{}", probe.body);
    let probe = probe.json()?["_id"].clone();

    // An empty project whose owner wants to see their servers and their telemetry.
    let mut owner = Owner {
        router,
        pool: &pool,
        headers: vec![("cookie", cookie.as_str())],
    };
    let project = owner.makes("project", json!({ "name": "Shop" })).await?;
    owner.headers.push(("tenantid", project.as_str()));
    let goals = json!({ "goals": ["infrastructure", "telemetry"] });
    let path = "/api/welcome-checklist/goals";
    let chosen = post_json(router, path, &goals, &owner.headers).await?;
    assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.body);

    // They make a monitor, an SLO, an incident and an alert.
    let steps = json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [
        {"_type": "MonitorStep", "value": {
            "id": Uuid::new_v4().to_string(),
            "monitorDestination": {"_type": "URL", "value": "https://shop.example.com"},
            "monitorCriteria": {"_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": Uuid::new_v4().to_string(), "name": "Online", "filterCondition": "All",
                        "filters": [{"checkOn": "Is Online", "filterType": "True"}],
                    },
                }],
            }},
        }},
    ]}});
    let monitor = json!({
        "name": "Checkout", "monitorType": "Website", "monitorSteps": steps,
        "monitoringInterval": "* * * * *",
    });
    let monitor = owner.makes("monitor", monitor).await?;
    let slo = json!({
        "name": "Checkout availability", "sliType": "Monitor Uptime", "targetPercentage": 99.5,
        "monitors": [{ "_id": monitor }],
    });
    owner.makes("service-level-objective", slo).await?;
    for (kind, severities, column) in [
        ("incident", "IncidentSeverity", "incidentSeverityId"),
        ("alert", "AlertSeverity", "alertSeverityId"),
    ] {
        let severity: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{severities}" WHERE "projectId" = $1::uuid LIMIT 1"#
        )))
        .bind(&project)
        .fetch_one(&pool)
        .await?;
        owner
            .makes(
                kind,
                json!({ "title": "Checkout is slow", column: severity }),
            )
            .await?;
    }

    // The probe checks the monitor, and the SLO is worked out.
    let check = json!({
        "probeId": probe, "probeKey": PROBE_KEY,
        "probeMonitorResponse": {
            "projectId": project, "monitorId": monitor, "probeId": probe,
            "isOnline": true, "responseCode": 200, "responseTimeInMs": 120,
            "monitoredAt": Utc::now().to_rfc3339(),
        },
    });
    let path = "/probe-ingest/probe/response/ingest";
    let taken = post_json(router, path, &check, &[]).await?;
    assert!(taken.status.is_success(), "{}", taken.body);
    PgQueueBackend::new(pool.clone())
        .enqueue(&EnqueueJob::new(
            QueueName::Worker.as_str(),
            json!({ "jobName": "Slo:EvaluateSlos", "isScheduledRun": false, "data": {} }),
        ))
        .await?;
    // OneUptime stored metrics of all four, and what the owner is told has not changed.
    let own = ["MetricItemV3", "MutableMetricItem"]
        .map(|table| {
            format!(
                "SELECT splitByChar('.', name)[2] AS subject FROM {table} WHERE projectId = '{project}'"
            )
        })
        .join(" UNION ALL ");
    let own = format!("SELECT DISTINCT subject FROM ({own}) ORDER BY subject");
    let own = rows_once(&clickhouse, &own, 4).await?;
    let all_four = ["alert", "incident", "monitor", "slo"];
    assert_eq!(own, all_four.map(|subject| json!({ "subject": subject })));
    let both = |is_done| {
        BTreeMap::from(
            ["infrastructure", "telemetry"].map(|step: &str| (step.to_string(), is_done)),
        )
    };
    assert_eq!(owner.steps().await?, both(false));
    assert!(!owner.is_told_to_watch_telemetry().await?);
    let received = owner.received(&project).await?;
    assert!(received.is_empty(), "{received:?}");

    // Now they send one metric.
    let key = telemetry_key(&pool, &project).await?;
    let sent = Utc::now();
    let metric = json!({"resourceMetrics": [{
        "resource": {"attributes": [
            {"key": "service.name", "value": {"stringValue": "checkout"}},
        ]},
        "scopeMetrics": [{"scope": {"name": "shop"}, "metrics": [{
            "name": "basket.size",
            "gauge": {"dataPoints": [{
                "timeUnixNano": (sent.timestamp_millis() * 1_000_000).to_string(),
                "asDouble": 3.0,
            }]},
        }]}],
    }]});
    let token = [("x-oneuptime-token", key.as_str())];
    let answer = post_json(router, "/otlp/v1/metrics", &metric, &token).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    let asked = Instant::now();
    let received = loop {
        let received = owner.received(&project).await?;
        if !received.is_empty() {
            break received;
        }
        assert!(asked.elapsed() < LIMIT, "the metric is not marked");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let [(first, since)] = received.as_slice() else {
        return Err(format!("{received:?}").into());
    };
    assert_eq!(first, "first_metrics_received");
    assert!(*since >= sent, "marked at {since}, sent at {sent}");
    assert_eq!(owner.steps().await?, both(true));
    assert!(owner.is_told_to_watch_telemetry().await?);
    pool.close().await;
    Ok(())
}

/// The marks of every project, by its name.
async fn marks(pool: &PgPool) -> TestResult<Vec<(String, String)>> {
    let mut marks: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT p."name", m."milestone" FROM "ProjectMilestone" m
           JOIN "Project" p ON p."_id" = m."projectId""#,
    )
    .fetch_all(pool)
    .await?;
    marks.sort();
    Ok(marks)
}

#[tokio::test]
async fn the_mark_set_for_oneuptimes_own_metrics_is_taken_back_once() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((_database, clickhouse)) = fresh_clickhouse_tables(&["MetricItemV3"]).await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    // Projects marked to have received metrics: the names in the list of their metrics, those
    // stored still, and whether the mark is right.
    let projects: [(&str, &[&str], &[&str], bool); 6] = [
        (
            "checks its website",
            &["oneuptime.monitor.response.time", "custom.monitor.basket"],
            &["oneuptime.monitor.response.time", "custom.monitor.basket"],
            false,
        ),
        ("had an SLO long ago", &["oneuptime.slo.target"], &[], false),
        (
            "sent metrics long ago",
            &["oneuptime.monitor.online", "http.server.duration"],
            &["oneuptime.monitor.online"],
            true,
        ),
        (
            "sends a metric its list does not name",
            &["oneuptime.monitor.online"],
            &["oneuptime.monitor.online", "http.server.duration"],
            true,
        ),
        (
            "sends a metric with a name like OneUptime's",
            &["oneuptimeless.requests"],
            &["oneuptimeless.requests"],
            true,
        ),
        ("nothing is known of its metrics", &[], &[], true),
    ];
    let now = Utc::now();
    let mut rows = String::new();
    for (name, listed, stored, _) in projects {
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ($1, $1, 1) RETURNING "_id""#,
        )
        .bind(name)
        .fetch_one(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectMilestone" ("projectId", "milestone", "reachedAt", "wasBackfilled", "version")
               SELECT $1, m, now(), false, 1 FROM unnest(ARRAY['first_monitor_created', 'first_metrics_received']) m"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        for metric in listed {
            sqlx::query(
                r#"INSERT INTO "MetricType" ("projectId", "name", "version") VALUES ($1, $2, 1)"#,
            )
            .bind(project)
            .bind(metric)
            .execute(&pool)
            .await?;
        }
        for metric in stored {
            let row = json!({
                "_id": Uuid::new_v4().to_string(), "createdAt": format_clickhouse_datetime(now),
                "projectId": project.to_string(), "primaryEntityId": project.to_string(),
                "name": metric, "time": format_clickhouse_datetime64(now), "value": 1.0,
                "retentionDate": format_clickhouse_datetime(now + ChronoDuration::days(30)),
            });
            rows.push_str(&format!("{row}\n"));
        }
    }
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3Local", rows.as_bytes())
        .await?;
    let runner = |clickhouse| {
        AppDomainDataMigrationRunner::new(
            pool.clone(),
            clickhouse,
            None,
            &services.env(&[]),
            ENCRYPTION_SECRET.to_string(),
            None,
        )
    };
    let without_clickhouse = runner(None).run_domain_migration(REPAIR).await;
    assert!(without_clickhouse.is_err_and(|error| error.contains("ClickHouse connection")));

    assert_eq!(marks(&pool).await?.len(), 12);
    let mut right: Vec<(String, String)> = Vec::new();
    for (name, _, _, is_right) in projects {
        right.push((name.to_string(), "first_monitor_created".to_string()));
        if is_right {
            right.push((name.to_string(), "first_metrics_received".to_string()));
        }
    }
    right.sort();
    let runner = runner(Some(clickhouse.clone()));
    for _ in 0..2 {
        runner.run_domain_migration(REPAIR).await?;
        assert_eq!(marks(&pool).await?, right);
    }
    pool.close().await;
    Ok(())
}
