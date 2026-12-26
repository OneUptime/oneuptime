//! Metrics monitors written in PromQL, end to end (#16925): over metrics as OpenTelemetry sends
//! them, they judge what the PromQL page and Grafana show of them.

use crate::anomalies::Project;
use crate::checks_at_once::clickhouse_that_says;
use crate::complete_monitoring::{
    build_evaluator_and_store, current_status, ids_of_project, single_criteria_steps,
    steps_of_template,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_analytics_api::promql_loki::{EvalSeries, PromqlEvaluator, PromqlExpression, PromqlTimes};
use ou_cache::LocalCacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::monitor_log::ClickHouseMonitorLogWriter;
use ou_monitor::telemetry_monitor::{TelemetryMonitorEvaluationJob, TelemetryMonitorEvaluator};
use ou_testkit::block_on_a_server_thread;
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod imported_rules;
mod monitor_this_oneuptime;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// What an expression answers for a monitor of the project, at each minute from the first time.
pub(super) async fn answer_of(
    (pool, clickhouse): (&PgPool, &ClickHouseClient),
    project_id: Uuid,
    written: &str,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
) -> Result<Vec<EvalSeries>, TestError> {
    let parsed = written.parse::<PromqlExpression>();
    let expression = parsed.map_err(|problem| format!("{written}: {problem:?}"))?;
    let times = PromqlTimes {
        start_ms: start.timestamp_millis(),
        end_ms: end.timestamp_millis(),
        step_ms: 60_000,
    };
    let evaluator = PromqlEvaluator::new(clickhouse.clone(), pool.clone());
    let answer = evaluator.evaluate(project_id, &[], &expression, times);
    Ok(answer.await?.series)
}

/// A monitor that opens an incident and an alert while an expression is above a value.
async fn monitor_of(
    project: &Project,
    written: &str,
    above: f64,
    services: &[Uuid],
) -> Result<Uuid, TestError> {
    let window = ("Past 5 Minutes", "Any Value");
    monitor_over(project, window, written, above, services).await
}

/// The same for a window, and what of it is compared.
async fn monitor_over(
    project: &Project,
    (window, compared): (&str, &str),
    written: &str,
    above: f64,
    services: &[Uuid],
) -> Result<Uuid, TestError> {
    let condition = json!([{
        "checkOn": "Metric Value", "filterType": "Greater Than", "value": above,
        "metricMonitorOptions": { "metricAggregationType": compared },
    }]);
    let step = json!({
        "rollingTime": window,
        "queryLanguage": "PromQL",
        "promQLQuery": written,
        "telemetryServiceIds": services,
        "metricViewConfig": { "queryConfigs": [] },
    });
    let step = Some(("metricMonitor", step));
    let mut steps = single_criteria_steps("step", "above", &project.seeded, condition, step);
    let criteria = &mut steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
        ["value"]["monitorCriteriaInstanceArray"][0]["value"];
    criteria["createAlerts"] = json!(true);
    criteria["alerts"] = json!([{
        "id": "alert", "title": "Too much", "description": "",
        "alertSeverityId": "44444444-4444-4444-8444-444444444444", "autoResolveAlert": true,
    }]);
    let steps = ids_of_project(&project.seeded, &steps)?;
    project
        .monitor_with_steps(monitor_type::METRICS, steps)
        .await
}

/// Lists metrics in the catalogue of the project: the name, the unit, and whether it only goes
/// up.
async fn catalogue(project: &Project, metrics: &[(&str, &str, bool)]) -> TestResult {
    for (name, unit, is_monotonic) in metrics {
        sqlx::query(
            r#"INSERT INTO "MetricType" (
                   "_id", "version", "projectId", "name", "unit", "isMonotonic"
               ) VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project.seeded.project_id)
        .bind(name)
        .bind(unit)
        .bind(is_monotonic)
        .execute(&project.pool)
        .await?;
    }
    Ok(())
}

/// Ten minutes of a web shop that is in trouble all the while, a point every half minute.
async fn seed_a_shop_in_trouble(project: &Project) -> TestResult {
    let metrics = [
        ("cpu.usage", "%", false),
        ("http.requests", "1", true),
        ("queue.depth", "{message}", false),
        ("http.server.request.duration", "s", false),
        ("orders.failed", "{order}", true),
        // These are stored as Prometheus calls them.
        ("node_load1", "", false),
        ("app_requests_total", "", true),
    ];
    catalogue(project, &metrics).await?;
    let service = Uuid::new_v4();
    let mut rows = Vec::new();
    for number in 0..=20_i64 {
        let at = project.now - ChronoDuration::seconds(30 * (20 - number) + 5);
        let mut point = |name: &str, point_type: &str, more: Value, fields: Value| {
            let mut attributes =
                json!({ "resource.service.name": "web", "resource.host.name": "web-1" });
            if let (Some(attributes), Some(more)) = (attributes.as_object_mut(), more.as_object()) {
                attributes.extend(more.clone());
            }
            let mut row = json!({
                "name": name, "metricPointType": point_type, "attributes": attributes,
            });
            if let (Some(row), Some(fields)) = (row.as_object_mut(), fields.as_object()) {
                row.extend(fields.clone());
            }
            rows.push(project.row(service, "time", at, row));
        };
        let gauge = |value: f64| json!({ "value": value });
        let counted = |a_time: i64| {
            json!({
                "value": a_time * number, "isMonotonic": true, "aggregationTemporality": "Cumulative",
            })
        };
        point("cpu.usage", "Gauge", json!({}), gauge(95.0));
        point("queue.depth", "Gauge", json!({}), gauge(1_500.0));
        point("node_load1", "Gauge", json!({}), gauge(9.0));
        point(
            "http.requests",
            "Sum",
            json!({ "code": "200" }),
            counted(91),
        );
        point("http.requests", "Sum", json!({ "code": "500" }), counted(9));
        point(
            "app_requests_total",
            "Sum",
            json!({ "status": "503" }),
            counted(9),
        );
        let failed = json!({
            "value": 2, "isMonotonic": true, "aggregationTemporality": "Delta",
        });
        point("orders.failed", "Sum", json!({}), failed);
        let durations = json!({
            "count": 100 * number, "sum": 90 * number, "aggregationTemporality": "Cumulative",
            "bucketCounts": [10 * number, 20 * number, 70 * number, 0],
            "explicitBounds": [0.1, 0.5, 2.5],
        });
        point(
            "http.server.request.duration",
            "Histogram",
            json!({}),
            durations,
        );
    }
    project.insert("MetricItemV3", &rows).await
}

/// Each metric of the shop is over its limit, however the documentation and Grafana ask for it.
/// Those stored under a name of OpenTelemetry's were not found, and most functions not known.
#[tokio::test]
async fn a_metric_over_its_limit_opens_an_incident_and_an_alert() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    seed_a_shop_in_trouble(&project).await?;
    let error_share = r#"sum(rate(http_requests_total{code="500"}[5m])) / sum(rate(http_requests_total[5m])) * 100"#;
    let slowest = "histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))";
    for (written, above, opened) in [
        ("cpu_usage", 90.0, 1),
        ("cpu_usage_percent", 90.0, 1),
        (r#"cpu_usage_percent{resource_host_name="web-1"}"#, 90.0, 1),
        (r#"cpu_usage_percent{job="web"}"#, 90.0, 1),
        ("max by (resource_host_name) (cpu_usage_percent)", 90.0, 1),
        (
            r#"sum by (code) (rate(http_requests_total{code=~"5.."}[5m]))"#,
            0.2,
            1,
        ),
        (error_share, 5.0, 1),
        ("increase(orders_failed_total[5m])", 10.0, 1),
        ("absent(never_sent_total)", 0.0, 1),
        (slowest, 2.0, 1),
        ("queue_depth > 1000", 1_000.0, 1),
        ("topk(1, queue_depth)", 1_000.0, 1),
        ("clamp_max(queue_depth, 2000)", 1_000.0, 1),
        ("node_load1", 5.0, 1),
        (
            r#"sum by (job) (rate(app_requests_total{status=~"5.."}[5m]))"#,
            0.2,
            1,
        ),
        // More than any number.
        ("sum(queue_depth) / 0", 1_000.0, 1),
        // And none of these is.
        ("cpu_usage", 99.0, 0),
        (r#"cpu_usage_percent{job="shop"}"#, 90.0, 0),
        (error_share, 10.0, 0),
        (slowest, 2.5, 0),
        ("absent(cpu_usage)", 0.0, 0),
        ("queue_depth > 2000", 0.0, 0),
    ] {
        let monitor = monitor_of(&project, written, above, &[]).await?;
        let judged = project.judge(monitor, project.now).await?;
        let records = (judged.incidents_opened.len(), judged.alerts_opened.len());
        assert_eq!(records, (opened, opened), "{written} > {above}");
        let is_down = judged.status_changed_to.is_some();
        assert_eq!(is_down, opened > 0, "{written} > {above}");
    }
    Ok(())
}

/// A point of a gauge half a minute ago.
fn gauge(project: &Project, service: Uuid, name: &str, value: f64, attributes: Value) -> Value {
    let at = project.now - ChronoDuration::seconds(30);
    let point = json!({
        "name": name, "metricPointType": "Gauge", "value": value, "attributes": attributes,
    });
    project.row(service, "time", at, point)
}

/// The labels of a series, its fingerprint, and the attributes that made the labels are Node's
/// (`PromQLMetricMonitor.test.ts`): an incident of a series that was open during the upgrade is
/// found again by them.
#[tokio::test]
async fn a_series_is_named_as_node_named_it() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let metrics = [
        ("queue.depth", "{message}", false),
        ("windows.service.status", "", false),
        ("app.state", "", false),
        ("tenant.load", "", false),
        ("shop.load", "", false),
    ];
    catalogue(&project, &metrics).await?;
    let (api, other) = (Uuid::new_v4(), Uuid::new_v4());
    let spooler = |host: &str| json!({ "name": "Spooler", "startup_mode": "auto", "resource.host.name": host });
    let of_checkout =
        json!({ "resource.service.name": "checkout", "resource.host.name": "app-01" });
    let of_shop = json!({
        "oneuptime.service.id": "s-1", "resource.service.name": "checkout",
        "resource.service.namespace": "shop", "resource.service.instance.id": "pod-7",
    });
    let rows = [
        gauge(
            &project,
            api,
            "queue.depth",
            140.0,
            json!({ "resource.service.name": "api" }),
        ),
        gauge(
            &project,
            other,
            "queue.depth",
            150.0,
            json!({ "resource.service.name": "mail" }),
        ),
        gauge(
            &project,
            other,
            "windows.service.status",
            1.0,
            spooler("web-01"),
        ),
        gauge(
            &project,
            other,
            "windows.service.status",
            4.0,
            spooler("web-02"),
        ),
        gauge(&project, other, "app.state", 1.0, of_checkout),
        gauge(
            &project,
            other,
            "tenant.load",
            1.0,
            json!({ "tenant.id": "t-1", "shard": "a" }),
        ),
        gauge(
            &project,
            other,
            "tenant.load",
            1.0,
            json!({ "tenant_id": "t-1", "shard": "b" }),
        ),
        gauge(
            &project,
            other,
            "tenant.load",
            1.0,
            json!({ "tenant_id": "t-2", "shard": "b" }),
        ),
        gauge(&project, other, "shop.load", 1.0, of_shop.clone()),
    ];
    project.insert("MetricItemV3", &rows).await?;

    let of_team = r#"label_replace(sum by (job, resource_host_name) (app_state), "team", "payments", "", "")"#;
    for (written, services, expected) in [
        (
            "queue_depth > 100",
            &[api][..],
            vec![(
                "4ea044aedbb95955",
                json!({ "job": "api", "resource_service_name": "api" }),
                json!({ "resource.service.name": "api" }),
                json!([]),
            )],
        ),
        (
            r#"windows_service_status{name="Spooler"} != 4"#,
            &[],
            // A host is no `instance`.
            vec![(
                "96735451647ab1d7",
                json!({ "name": "Spooler", "resource_host_name": "web-01", "startup_mode": "auto" }),
                spooler("web-01"),
                json!([]),
            )],
        ),
        (
            of_team,
            &[],
            vec![(
                "1e11c622593d2757",
                json!({ "job": "checkout", "resource_host_name": "app-01", "team": "payments" }),
                json!({ "resource.host.name": "app-01", "resource.service.name": "checkout" }),
                json!(["team"]),
            )],
        ),
        (
            "sum by (tenant_id) (tenant_load)",
            &[],
            // Two attributes say `t-1`, and nobody can tell which of them is meant.
            vec![
                (
                    "ed5ff4bbaf593607",
                    json!({ "tenant_id": "t-1" }),
                    json!({}),
                    json!(["tenant_id"]),
                ),
                (
                    "6a776a1895aec7cd",
                    json!({ "tenant_id": "t-2" }),
                    json!({ "tenant_id": "t-2" }),
                    json!([]),
                ),
            ],
        ),
        (
            "shop_load",
            &[],
            vec![(
                "da3e9e046a48551f",
                json!({
                    "instance": "pod-7", "job": "shop/checkout", "oneuptime_service_id": "s-1",
                    "resource_service_instance_id": "pod-7", "resource_service_name": "checkout",
                    "resource_service_namespace": "shop",
                }),
                of_shop.clone(),
                json!([]),
            )],
        ),
    ] {
        let monitor = monitor_of(&project, written, 0.0, services).await?;
        let judged = project.judge(monitor, project.now).await?;
        let records: Vec<(String, Value)> = sqlx::query_as(
            r#"SELECT "seriesFingerprint", "seriesLabels" FROM "Incident" WHERE "_id" = ANY($1)
               ORDER BY "seriesLabels"::text"#,
        )
        .bind(&judged.incidents_opened)
        .fetch_all(&project.pool)
        .await?;
        let named: Vec<(String, Value)> = expected
            .iter()
            .map(|(fingerprint, labels, _, _)| (fingerprint.to_string(), labels.clone()))
            .collect();
        assert_eq!(records, named, "{written}");

        let log = project.log_of_check(monitor, project.now).await?;
        let made_of: Vec<&Value> = log["seriesBreakdown"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|series| &series["labelAttributes"])
            .collect();
        let expected: Vec<Value> = expected
            .into_iter()
            .map(|(_, _, attributes, not_carried)| {
                json!({ "attributes": attributes, "notCarried": not_carried })
            })
            .collect();
        assert_eq!(made_of, expected.iter().collect::<Vec<_>>(), "{written}");
    }
    Ok(())
}

/// Queues of a project, more of them than one check carries over an hour: their names end in their
/// numbers. Each has a point at `at`, of the value that `value_of` gives it.
async fn fill_queues(
    project: &Project,
    numbers: impl Iterator<Item = usize>,
    at: DateTime<Utc>,
    value_of: impl Fn(usize) -> f64,
) -> TestResult {
    let rows = numbers.map(|number| {
        let point = json!({
            "name": "queue.depth", "metricPointType": "Gauge", "value": value_of(number),
            "attributes": { "queue": format!("q-{number:04}") },
        });
        project.row(Uuid::nil(), "time", at, point)
    });
    project
        .insert("MetricItemV3", &rows.collect::<Vec<Value>>())
        .await
}

const QUEUES: usize = 1_100;

/// A monitor of those queues that looks back over an hour. A queue that stays above 1,000 takes it
/// offline and opens an incident, and one that was below 10 brings it back.
async fn monitor_of_queues(project: &Project) -> Result<Uuid, TestError> {
    let compared = |filter_type: &str, value: u32, aggregation: &str| {
        json!([{
            "checkOn": "Metric Value", "filterType": filter_type, "value": value,
            "metricMonitorOptions": { "metricAggregationType": aggregation },
        }])
    };
    let criteria = |name: &str, status: &str, filters: Value, incidents: Value| {
        json!({
            "_type": "MonitorCriteriaInstance",
            "value": {
                "id": name, "name": name, "description": "",
                "filterCondition": "All", "filters": filters,
                "changeMonitorStatus": true, "monitorStatusId": status,
                "createIncidents": name == "Full", "incidents": incidents,
                "createAlerts": false, "alerts": [],
            },
        })
    };
    let incident = json!([{
        "id": "full", "title": "A queue is full", "description": "",
        "incidentSeverityId": "33333333-3333-4333-8333-333333333333", "autoResolveIncident": true,
    }]);
    let (online, offline) = (
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
    );
    let template = json!({
        "config": {
            "rollingTime": "Past 1 Hour",
            "queryLanguage": "PromQL",
            "promQLQuery": "last_over_time(queue_depth[2h])",
            "metricViewConfig": { "queryConfigs": [] },
        },
        "criteria": [
            criteria("Full", offline, compared("Greater Than", 1_000, "Minimum Value"), incident),
            criteria("Empty", online, compared("Less Than", 10, "Minimum Value"), json!([])),
        ],
    });
    let steps = steps_of_template(&project.seeded, "metricMonitor", &template)?;
    project
        .monitor_with_steps(monitor_type::METRICS, steps)
        .await
}

/// The series of the incidents that are open, one that stands for several as "several".
async fn open_incidents(project: &Project) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COALESCE(incident."seriesLabels"->>'queue', 'several') FROM "Incident" incident
           JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
           WHERE incident."projectId" = $1 AND NOT state."isResolvedState"
           ORDER BY 1"#,
    )
    .bind(project.seeded.project_id)
    .fetch_all(&project.pool)
    .await
}

/// A check carries only so many points. Every series is judged all the same: the last one opens
/// its incident, keeps the monitor offline while it is between the two criteria, and brings it
/// back.
#[tokio::test]
async fn the_last_of_many_series_is_judged_like_the_first() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let last = QUEUES - 1;
    let long_ago = project.now - ChronoDuration::minutes(61);
    let value_of = |number| if number == last { 1_500.0 } else { 500.0 };
    fill_queues(&project, 0..QUEUES, long_ago, value_of).await?;
    let monitor = monitor_of_queues(&project).await?;
    let (online, offline) = (
        project.seeded.online_status_id.to_string(),
        project.seeded.offline_status_id.to_string(),
    );

    let name = format!("q-{last:04}");
    for (minute, new_value, open, status) in [
        (0, None, &[name.as_str()][..], &offline),
        (1, Some(500.0), &[], &offline),
        (2, None, &[], &offline),
        (3, Some(5.0), &[], &online),
    ] {
        let at = project.now + ChronoDuration::minutes(minute);
        if let Some(value) = new_value {
            let just_before = at - ChronoDuration::seconds(30);
            fill_queues(&project, last..QUEUES, just_before, |_| value).await?;
        }
        project.judge(monitor, at).await?;
        assert_eq!(open_incidents(&project).await?, open, "minute {minute}");
        let is_now = current_status(&project.store, monitor).await?;
        assert_eq!(&is_now, status, "minute {minute}");
        let log = project.log_of_check(monitor, at).await?;
        let summary = &log["evaluationSummary"];
        assert_eq!(summary["seriesJudged"], QUEUES, "minute {minute}");
        let events = summary["events"].as_array().ok_or("events")?;
        let is_left_out = |event: &Value| event["type"] == "series-left-out";
        assert!(!events.iter().any(is_left_out), "{events:?}");
    }
    Ok(())
}

/// When more series fail than one check carries, the monitor's log says how many were left out.
/// What is open for one of those stays open: nobody knows whether it is over.
#[tokio::test]
async fn what_is_open_for_a_series_that_is_left_out_stays_open() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let monitor = monitor_of_queues(&project).await?;
    let just_before = project.now - ChronoDuration::seconds(30);
    fill_queues(&project, 0..QUEUES, just_before, |_| 1_500.0).await?;
    // With a point each, one check carries them all: an incident for each of the first fifty, and
    // one for the others.
    project.judge(monitor, project.now).await?;
    let first_fifty = (0..50).map(|number| format!("q-{number:04}"));
    let open: Vec<String> = first_fifty.chain(["several".to_string()]).collect();
    assert_eq!(open_incidents(&project).await?, open);

    // An hour later each has sixty, and the first fifty queues are empty.
    let later = project.now + ChronoDuration::minutes(60);
    let just_before = later - ChronoDuration::seconds(30);
    fill_queues(&project, 0..50, just_before, |_| 5.0).await?;
    project.judge(monitor, later).await?;
    assert_eq!(open_incidents(&project).await?, open);
    let said = project.events_of_check(monitor, later).await?;
    let said = said.iter().find(|event| event["type"] == "series-left-out");
    assert_eq!(
        said.ok_or("a word on those left out")?["message"],
        "More series meet a criteria, or have an incident or alert open, than one check can act on. \
         100 of them were left out: nothing opened or resolved for them. Aggregate the expression, \
         add label matchers, or shorten its time range."
    );
    Ok(())
}

/// PromQL calls the host of a series `resource_host_name`. Its incident and its alert are linked
/// to the host all the same.
#[tokio::test]
async fn the_records_of_a_series_are_linked_to_its_host() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let hosts = [("web-1", Uuid::new_v4()), ("web-2", Uuid::new_v4())];
    for (name, id) in hosts {
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
               VALUES ($1, 1, $2, $3, $3, $3)"#,
        )
        .bind(id)
        .bind(project.seeded.project_id)
        .bind(name)
        .execute(&project.pool)
        .await?;
    }
    let of_host = |host: &str, value: f64| {
        let attributes = json!({ "resource.host.name": host });
        gauge(&project, Uuid::nil(), "cpu.usage", value, attributes)
    };
    let rows = [of_host("web-1", 95.0), of_host("web-2", 5.0)];
    project.insert("MetricItemV3", &rows).await?;

    let written = "max by (resource_host_name) (cpu_usage)";
    let monitor = monitor_of(&project, written, 90.0, &[]).await?;
    let judged = project.judge(monitor, project.now).await?;
    for (table, record, opened) in [
        ("IncidentHost", "incidentId", &judged.incidents_opened),
        ("AlertHost", "alertId", &judged.alerts_opened),
    ] {
        let linked: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "hostId" FROM "{table}" WHERE "{record}" = ANY($1)"#
        )))
        .bind(opened)
        .fetch_all(&project.pool)
        .await?;
        assert_eq!((opened.len(), linked), (1, vec![hosts[0].1]), "{table}");
    }
    Ok(())
}

/// An expression that fails, or takes too long, opens nothing. The monitor's log says why, and
/// its next check is made as if nothing had been.
#[tokio::test]
async fn an_expression_that_is_not_answered_is_told_in_the_log_of_its_monitor() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let queue = |name: &str, zone: &str| {
        let attributes = json!({ "queue": "orders", "zone": zone });
        gauge(&project, Uuid::nil(), name, 1_500.0, attributes)
    };
    let rows = [
        queue("queue.depth", "a"),
        queue("queue.limit", "a"),
        queue("queue.limit", "b"),
    ];
    project.insert("MetricItemV3", &rows).await?;
    let next = project.now + ChronoDuration::minutes(1);

    for (written, why) in [
        ("sum(queue_depth", "The PromQL expression does not parse: "),
        (
            "queue_depth[5m]",
            "The PromQL expression is a range vector, which a monitor cannot compare.",
        ),
        (
            // The queue has two limits.
            "queue_depth / on (queue) queue_limit",
            "The PromQL expression could not be evaluated: ",
        ),
    ] {
        let monitor = monitor_of(&project, written, 0.0, &[]).await?;
        for at in [project.now, next] {
            let judged = project.judge(monitor, at).await?;
            assert_eq!(judged.incidents_opened.len(), 0, "{written}");
            let said = project.events_of_check(monitor, at).await?;
            assert_eq!(said.len(), 1, "{written}: {said:?}");
            assert_eq!(said[0]["type"], "not-evaluated", "{written}");
            let message = said[0]["message"].as_str().unwrap_or_default();
            assert!(message.contains(why), "{written}: {message}");
        }
    }

    // ClickHouse stops the query, and later fails it for another reason.
    let lock = Arc::new(LocalCacheBackend::new(100));
    let monitor = monitor_of(&project, "queue_depth", 1_000.0, &[]).await?;
    let with_clickhouse_that_says = |status: &'static str, said: &'static str| {
        let (project, lock) = (&project, Arc::clone(&lock));
        async move {
            let clickhouse = clickhouse_that_says(Duration::from_millis(50), status, said).await?;
            let (evaluator, _) = build_evaluator_and_store(&project.pool, lock)?;
            let log = ClickHouseMonitorLogWriter::new(project.clickhouse.clone());
            let evaluator = evaluator.with_monitor_log_writer(Arc::new(log));
            let pool = project.pool.clone();
            let telemetry = TelemetryMonitorEvaluator::new(pool, clickhouse, evaluator);
            Ok::<_, TestError>(Arc::new(telemetry))
        }
    };
    let is_slow = with_clickhouse_that_says(
        "408 Request Timeout",
        "Code: 159. DB::Exception: Timeout exceeded: elapsed 45000.2 ms, maximum: 45000 ms. \
         (TIMEOUT_EXCEEDED)",
    );
    let judged = is_slow
        .await?
        .evaluate_monitor(monitor, project.now)
        .await?;
    assert_eq!(judged.incidents_opened.len(), 0);
    let said = project.events_of_check(monitor, project.now).await?;
    let message = said[0]["message"].as_str().unwrap_or_default();
    let took_too_long = "The query took longer than 30 seconds. Shorten the time range, add label \
                         matchers, or aggregate fewer series.";
    assert!(message.contains(took_too_long), "{message}");
    let judged = project.judge(monitor, next).await?;
    assert_eq!(judged.incidents_opened.len(), 1);

    // A check that failed is tried again, and told of when it is given up.
    let is_full = with_clickhouse_that_says(
        "500 Internal Server Error",
        "Code: 241. DB::Exception: Memory limit (total) exceeded. (MEMORY_LIMIT_EXCEEDED)",
    );
    let job = TelemetryMonitorEvaluationJob::new(is_full.await?);
    let monitor = monitor_of(&project, "queue_depth", 1_000.0, &[]).await?;
    let started = Utc::now();
    for attempt in 1..=3 {
        let check = WorkerJobContext::new(
            "TelemetryMonitorEvaluation",
            QueueName::TelemetryMonitorEvaluation,
            json!({ "data": { "monitorId": monitor.to_string() } }),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        let failed = job.run(check.with_attempt(attempt, 3)).await;
        let error = failed
            .err()
            .ok_or("a check without its metrics")?
            .to_string();
        assert!(error.contains("Memory limit"), "{error}");
    }
    let said = project.events_of_check(monitor, started).await?;
    let title = "Not evaluated: OneUptime failed to evaluate this check";
    assert_eq!((said.len(), &said[0]["title"]), (1, &json!(title)));
    let checks =
        format!("SELECT count() AS checks FROM MonitorLogV4 WHERE monitorId = '{monitor}'");
    let told: Vec<Value> = project.clickhouse.query_json_rows(&checks).await?;
    assert_eq!(told[0]["checks"].to_string().trim_matches('"'), "1");
    Ok(())
}

/// Each level of an expression is a step of the stack, and a check stands deeper in it than a
/// request of the PromQL tab. One that runs out of it ends the server with all its monitors.
#[test]
fn the_deepest_expressions_that_are_read_are_judged() -> TestResult {
    block_on_a_server_thread(|| async {
        let Some(project) = Project::open().await? else {
            return Ok(());
        };
        let up = gauge(&project, Uuid::new_v4(), "up", 2.5, json!({ "job": "api" }));
        project.insert("MetricItemV3", &[up]).await?;
        for (before, after) in [
            ("(", ")"),
            ("-", ""),
            ("", " + up"),
            ("", " * 2"),
            ("1 ^ ", ""),
            ("abs(", ")"),
            ("sum(", ")"),
        ] {
            let nested = |levels| format!("{}up{}", before.repeat(levels), after.repeat(levels));
            let is_read = |written: &String| written.parse::<PromqlExpression>().is_ok();
            let deepest = (1..200).rev().map(nested).find(is_read);
            let deepest = deepest.ok_or("an expression that is read")?;
            let monitor = monitor_of(&project, &deepest, -1_000.0, &[]).await?;
            let judged = project.judge(monitor, project.now).await?;
            assert_eq!(judged.incidents_opened.len(), 1, "{deepest}");
        }
        Ok::<(), TestError>(())
    })?
}
