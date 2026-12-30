//! What the reason of an incident says of the metrics its monitor compared (#17329): the
//! resources the criteria is met by, what probably went wrong, and where the Dashboard shows more.
//! The texts are what Node wrote of the same checks.

use crate::anomalies::Project;
use crate::checks_at_once::clickhouse_that_notes;
use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_project_fixture, single_criteria_steps,
    SeededProject,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::Evaluation;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const RESTARTS: &str = "k8s.container.restarts";
const ABOVE_FIVE: (&str, i64) = ("restarts", 5);

/// A query, as the form of a monitor saves it.
fn query(
    (alias, title): (&str, &str),
    metric: &str,
    attributes: Value,
    group_by: &[&str],
) -> Value {
    json!({
        "metricAliasData": { "metricVariable": alias, "title": title, "legend": title },
        "metricQueryData": {
            "filterData": {
                "metricName": metric, "attributes": attributes, "aggegationType": "Max",
            },
            "groupByAttributeKeys": group_by,
        },
    })
}

/// A condition that any value of a query is above a limit.
fn is_above((alias, limit): (&str, i64)) -> Value {
    json!([{
        "checkOn": "Metric Value", "filterType": "Greater Than", "value": limit,
        "metricMonitorOptions": { "metricAlias": alias, "metricAggregationType": "Any Value" },
    }])
}

/// A monitor of the containers of a cluster that restart, over all of them or one by one.
fn steps_of_a_cluster(seeded: &SeededProject, group_by: &[&str]) -> Value {
    let settings = json!({
        "clusterIdentifier": "prod",
        "resourceScope": "Cluster",
        "resourceFilters": {},
        "rollingTime": "Past 5 Minutes",
        "metricViewConfig": {
            "queryConfigs": [query(("restarts", "Restarts"), RESTARTS, json!({}), group_by)],
        },
    });
    let settings = Some(("kubernetesMonitor", settings));
    single_criteria_steps("step", "above", seeded, is_above(ABOVE_FIVE), settings)
}

/// Why the incidents of a check were opened, by the labels of their series.
async fn reasons_of(pool: &PgPool, check: &Evaluation) -> TestResult<Vec<String>> {
    let reasons = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "Incident" WHERE "_id" = ANY($1)
           ORDER BY "seriesLabels"::text"#,
    );
    let reasons = reasons.bind(&check.incidents_opened).fetch_all(pool);
    Ok(reasons.await?)
}

/// What a point or a line of the container of a pod says of it.
fn of_container(cluster: &str, pod: &str) -> Value {
    json!({
        "resource.k8s.cluster.name": cluster, "resource.k8s.namespace.name": "shop",
        "resource.k8s.pod.name": pod, "resource.k8s.container.name": "api",
        "resource.k8s.deployment.name": "api", "resource.k8s.node.name": "node-1",
    })
}

/// The monitor judges twenty pods together, so nothing in what it compared says which three of
/// them keep restarting.
#[tokio::test]
async fn the_incident_of_a_cluster_names_the_containers_that_restart() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let mut points = Vec::new();
    let mut point = |cluster: &str, number: i64, restarts: i64| {
        // It had one restart less a minute earlier.
        for (seconds_ago, restarts) in [(150, restarts - 1), (90, restarts)] {
            let at = project.now - ChronoDuration::seconds(seconds_ago);
            let row = json!({
                "name": RESTARTS, "metricPointType": "Gauge", "value": restarts,
                "attributes": of_container(cluster, &format!("api-{number}")),
            });
            points.push(project.row(Uuid::nil(), "time", at, row));
        }
    };
    for number in 0..20 {
        let restarts = match number {
            7 => 42,
            3 => 17,
            11 => 6,
            _ => 1,
        };
        point("prod", number, restarts);
    }
    point("staging", 20, 99);
    project.insert("MetricItemV3", &points).await?;

    let printed = |pod: &str, seconds_ago: i64, severity: &str, body: Option<&str>| {
        let at = project.now - ChronoDuration::seconds(seconds_ago);
        let line = json!({
            "severityText": severity, "body": body, "attributes": of_container("prod", pod),
        });
        project.row(Uuid::nil(), "time", at, line)
    };
    let lines = [
        printed("api-7", 62, "", Some("starting")),
        printed("api-7", 61, "Warning", None),
        printed(
            "api-7",
            60,
            "Error",
            Some("panic: `config.yaml` has no database"),
        ),
        printed("api-7", 60 * 60, "Error", Some("an hour ago")),
        printed("api-3", 60, "Error", Some("of another container")),
    ];
    project.insert("LogItemV3", &lines).await?;

    let steps = steps_of_a_cluster(&project.seeded, &[]);
    let kind = monitor_type::KUBERNETES;
    let monitor = project.monitor_with_steps(kind, steps).await?;
    let judged = project.judge(monitor, project.now).await?;
    let reasons = reasons_of(&project.pool, &judged).await?;
    let [reason] = reasons.as_slice() else {
        return Err(format!("one incident, and not {}", reasons.len()).into());
    };
    let written_at = |seconds_ago: i64| {
        let at = project.now - ChronoDuration::seconds(seconds_ago);
        at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
    };
    let expected = format!(
        r#"
**Kubernetes Cluster Details**
- Cluster: prod
- Metric: Container Restarts (`k8s.container.restarts`)


**Affected Resources** (3 total)

1. **Container** `api` in pod `api-7` — **42**
   - Namespace: `shop`
   - Deployment: `api`
   - Node: `node-1`
2. **Container** `api` in pod `api-3` — **17**
   - Namespace: `shop`
   - Deployment: `api`
   - Node: `node-1`
3. **Container** `api` in pod `api-11` — **6**
   - Namespace: `shop`
   - Deployment: `api`
   - Node: `node-1`


**Root Cause Analysis**
Container restart count is elevated, indicating a potential CrashLoopBackOff condition.
The container `api` in pod `api-7` has restarted **42** times.
Common causes: application crash on startup, misconfigured environment variables, missing dependencies, OOM (Out of Memory) kills, failed health checks, or missing config maps/secrets.
Recommended actions: Check container logs with `kubectl logs api-7 -c api --previous` and inspect events with `kubectl describe pod api-7`.


**Recent Container Logs** (api-7 / api, last 15 minutes)

`{}` **Error** `` panic: `config.yaml` has no database ``

`{}` **Warning** {without_a_text}

`{}` **INFO** `starting`
"#,
        written_at(60),
        written_at(61),
        written_at(62),
        without_a_text = "",
    );
    let (found, of_the_cluster) = reason
        .split_once("\n\n**Kubernetes Cluster Details**")
        .ok_or_else(|| format!("nothing of the cluster: {reason}"))?;
    assert!(found.contains("**Filter Conditions Met**: "), "{found}");
    // The window that was judged is said last.
    let (of_the_cluster, window) = of_the_cluster
        .split_once("\n**Window Judged**: ")
        .ok_or_else(|| format!("no window: {reason}"))?;
    assert_eq!(window.lines().count(), 1, "{window}");
    let of_the_cluster = format!("\n**Kubernetes Cluster Details**{of_the_cluster}");
    assert_eq!(of_the_cluster, expected);
    // The change of the monitor's status says the same.
    assert_eq!(judged.root_cause.as_ref(), Some(reason));
    Ok(())
}

/// The labels of a series have its pod and nothing else. The rest is read of the rows of that
/// pod, whether the monitor asks the resource for its name or the rows (#20493).
#[tokio::test]
async fn the_incident_of_one_pod_says_where_it_runs() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let at = project.now - ChronoDuration::seconds(90);
    let points = [("api-3", 1), ("api-7", 42)].map(|(pod, restarts)| {
        let row = json!({
            "name": RESTARTS, "metricPointType": "Gauge", "value": restarts,
            "attributes": of_container("prod", pod),
        });
        project.row(Uuid::nil(), "time", at, row)
    });
    project.insert("MetricItemV3", &points).await?;
    for pod in ["resource.k8s.pod.name", "k8s.pod.name"] {
        let steps = steps_of_a_cluster(&project.seeded, &[pod]);
        let kind = monitor_type::KUBERNETES;
        let monitor = project.monitor_with_steps(kind, steps).await?;
        let judged = project.judge(monitor, project.now).await?;
        assert_eq!(judged.incidents_opened.len(), 1, "{pod}");
        let reason = judged.root_cause.unwrap_or_default();
        let named = "1. **Pod** `api-7` — **42**\n   - Namespace: `shop`\n   \
                     - Deployment: `api`\n   - Node: `node-1`";
        assert!(reason.contains(named), "{pod}: {reason}");
    }
    Ok(())
}

/// How deep a queue was at three minutes.
fn depths(queue: &str, values: [f64; 3]) -> Value {
    let points = ["11:56", "11:57", "11:58"].iter().zip(values);
    let points = points.map(|(at, value)| {
        let attributes = json!({ "queue": queue, "resource.host.name": "mq-1" });
        json!({
            "timestamp": format!("2026-12-24T{at}:00.000Z"), "value": value,
            "attributes": attributes,
        })
    });
    json!({ "data": points.collect::<Vec<Value>>() })
}

/// A Metrics monitor says what its metric is, which of its values are past the threshold, and
/// where the metric, the logs and the traces of that time are. Of one that judges its series one by
/// one the status says so of the first that met the criteria, and the incident of each opens with
/// what was found for it (#18980).
#[tokio::test]
async fn a_metric_past_its_limit_is_told_with_its_values_and_links() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let lock = Arc::new(LocalCacheBackend::new(100));
    let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
    let service = "651a0000-0000-4000-8000-0000000000aa";
    let now: DateTime<Utc> = "2026-12-24T12:00:00Z".parse()?;
    let dashboard = format!("http://localhost/dashboard/{}", seeded.project_id);
    let of_time = "2026-12-24T11%3A26%3A00.000Z&end=2026-12-24T12%3A11%3A00.000Z";
    let links = |queue: &str, filter: &str, start_and_end: &str| {
        format!(
            "\n\n\n[Open metric in dashboard]({dashboard}/metrics/view?metricQueries=%5B%7B%22aggregationType%22%3A%22Max%22%2C%22attributes%22%3A%7B{filter}%7D%2C%22metricName%22%3A%22queue.depth%22%2C%22serviceIds%22%3A%5B%22{service}%22%5D%7D%5D&startTime={metric_time})\n\n\n[Open logs in dashboard]({dashboard}/logs?filters=%5B%5B%22primaryEntityId%22%2C%5B%22{service}%22%5D%5D%2C%5B%22attributes.queue%22%2C%5B%22{queue}%22%5D%5D%5D&range=Custom&start={start_and_end})\n\n\n[Open traces in dashboard]({dashboard}/traces?search=%40queue%3A{queue}&filters=%5B%5B%22primaryEntityId%22%2C%22{service}%22%5D%5D&range=Custom&start={start_and_end})",
            metric_time = start_and_end.replace("&end=", "&endTime="),
        )
    };
    let details = |filters: &str, breaching: &str| {
        format!(
            "**Metric Details**\n- Metric: `queue.depth`\n- Alias: `depth`\n- Aggregation: Max\n{filters}\n\n\n**Breaching Samples**\n{breaching}"
        )
    };

    let of_orders = [1_500.0, 900.0, 1_700.5];
    let of_all = [
        ("mail", [1.0, 2.0, 3.0]),
        ("orders", of_orders),
        ("sms", [900.0, 2_000.0, 800.0]),
    ];
    for (filter, group_by, expected, of_series) in [
        (
            json!({ "queue": "orders" }),
            &[][..],
            details(
                "- Filters:\n  - `queue` = `orders`",
                "2 of 3 samples breached the threshold.\n\n1. `2026-12-24T11:56:00.000Z` — **1500**\n2. `2026-12-24T11:58:00.000Z` — **1700.5**",
            ) + &links("orders", "%22queue%22%3A%22orders%22", of_time),
            &[][..],
        ),
        (
            json!({}),
            &["queue"],
            details(
                "- Grouped By: `queue`",
                "2 of 3 samples breached the threshold.\n\n1. `2026-12-24T11:56:00.000Z` — **1500**\n   - `queue`: `orders`\n2. `2026-12-24T11:58:00.000Z` — **1700.5**\n   - `queue`: `orders`",
            ) + &links("orders", "", of_time),
            &[
                "- Orders waiting ranged from 1500 to 1700.5 across 2 of 3 readings, above the 1000 threshold.",
                "- Orders waiting was 2000 in 1 of 3 readings, above the 1000 threshold.",
            ],
        ),
    ] {
        let view = json!({
            "queryConfigs": [query(("depth", "Orders waiting"), "queue.depth", filter, group_by)],
        });
        let settings = json!({
            "rollingTime": "Past 5 Minutes", "metricViewConfig": view,
            "telemetryServiceIds": [{ "_type": "ObjectID", "value": service }],
        });
        let settings = Some(("metricMonitor", settings));
        let conditions = is_above(("depth", 1_000));
        let steps = single_criteria_steps("step", "above", &seeded, conditions, settings);
        let kind = monitor_type::METRICS;
        let monitor = seed_monitor(&pool, &store, &seeded, kind, steps, None, true).await?;
        let mut check = json!({
            "monitorId": monitor,
            "metricViewConfig": view,
            "metricResult": [depths("orders", of_orders)],
            "nativeUnitsByMetricName": { "queue.depth": "{message}" },
            "startAndEndDate": {
                "startValue": "2026-12-24T11:55:00.000Z", "endValue": "2026-12-24T12:00:00.000Z",
            },
        });
        if !group_by.is_empty() {
            let series = of_all.map(|(queue, values)| {
                json!({
                    "fingerprint": queue, "labels": { "queue": queue },
                    "aggregatedResults": [depths(queue, values)],
                })
            });
            check["seriesBreakdown"] = json!(series);
        }
        let judged = evaluator.evaluate_telemetry_response(monitor, Some("step"), &check, now);
        let judged = judged.await?;
        let mut reasons = reasons_of(&pool, &judged).await?;
        if group_by.is_empty() {
            assert_eq!(reasons.len(), 1, "{reasons:?}");
        } else {
            assert_eq!(reasons, of_series);
            reasons.clear();
        }
        reasons.extend(judged.root_cause);
        for reason in &reasons {
            let (head, after) = reason
                .split_once("\n\n**Metric Details**")
                .ok_or_else(|| format!("nothing of the metric: {reason}"))?;
            assert!(head.ends_with("**Criteria Name**: Trigger Offline"), "{head}");
            let (metric, found) = after
                .split_once("\n\n**Filter Conditions Met**: ")
                .ok_or_else(|| format!("not what was found of it: {reason}"))?;
            assert_eq!(format!("**Metric Details**{metric}"), expected);
            assert!(!found.trim().is_empty(), "{reason}");
        }
    }
    Ok(())
}

/// The rows are read when a record opens or the monitor leaves its normal status, and by no other
/// check. A record opens all the same when they cannot be.
#[tokio::test]
async fn a_check_that_changes_nothing_reads_nothing_for_its_reason() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let one_by_one = &["resource.k8s.pod.name"][..];
    let (ok, down) = ("200 OK", "500 Internal Server Error");
    for (status, group_by, opens, reads) in [
        (ok, &[][..], true, 1),
        // For the status of the monitor: its three incidents say what was found for each.
        (ok, one_by_one, true, 1),
        (ok, &[], false, 0),
        (down, &[], true, 1),
    ] {
        let (clickhouse, asked) =
            clickhouse_that_notes(Duration::from_millis(50), status, "").await?;
        let lock = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
        let evaluator = evaluator.with_clickhouse(clickhouse.writing_behind());
        let mut steps = steps_of_a_cluster(&seeded, group_by);
        let criteria = &mut steps["value"]["monitorStepsInstanceArray"][0]["value"]
            ["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"];
        criteria["createIncidents"] = json!(opens);
        criteria["changeMonitorStatus"] = json!(opens);
        let view = steps["value"]["monitorStepsInstanceArray"][0]["value"]["kubernetesMonitor"]
            ["metricViewConfig"]
            .clone();
        let kind = monitor_type::KUBERNETES;
        let monitor = seed_monitor(&pool, &store, &seeded, kind, steps, None, true).await?;

        let started = Utc::now();
        for (minute, restarts, incidents, reads) in [
            (0, 1, 0, 0),
            (1, 9, if group_by.is_empty() { 1 } else { 3 }, reads),
            // Everything is open already.
            (2, 10, 0, reads),
        ] {
            let now = started + ChronoDuration::minutes(minute);
            let before = |minutes: i64| (now - ChronoDuration::minutes(minutes)).to_rfc3339();
            let values = |pod: &str| {
                let attributes = json!({ "resource.k8s.pod.name": pod });
                json!({ "data": [{
                    "timestamp": before(1), "value": restarts,
                    "attributes": attributes,
                }] })
            };
            let mut check = json!({
                "monitorId": monitor,
                "metricViewConfig": view,
                "metricResult": [values("api-1")],
                "startAndEndDate": {
                    "startValue": before(5), "endValue": before(0),
                },
            });
            if !group_by.is_empty() {
                let series = ["api-1", "api-2", "api-3"].map(|pod| {
                    json!({
                        "fingerprint": pod, "labels": { "resource.k8s.pod.name": pod },
                        "aggregatedResults": [values(pod)],
                    })
                });
                check["seriesBreakdown"] = json!(series);
            }
            let judged = evaluator.evaluate_telemetry_response(monitor, Some("step"), &check, now);
            let judged = judged.await?;
            let case = format!("{status}, {group_by:?}, opens: {opens}, minute {minute}");
            let incidents = if opens { incidents } else { 0 };
            assert_eq!(judged.incidents_opened.len(), incidents, "{case}");
            let of_rows = |asked: &&String| asked.contains(" FROM MetricItemV3 ");
            let read = asked.lock().iter().filter(of_rows).count();
            assert_eq!(read, reads, "{case}: {:?}", asked.lock());
            let mut reasons = reasons_of(&pool, &judged).await?;
            if !group_by.is_empty() {
                let of_series =
                    |reason: &String| reason.starts_with("- ") && !reason.contains('\n');
                assert!(reasons.iter().all(of_series), "{case}: {reasons:?}");
                reasons.clear();
                // The status changes with the first of them.
                reasons.extend(judged.root_cause.filter(|_| incidents > 0));
            }
            for reason in reasons {
                let details = "\n**Kubernetes Cluster Details**\n- Cluster: prod\n";
                assert!(reason.contains(details), "{case}: {reason}");
                // No row names a resource, but the labels of a series do.
                let is_named = reason.contains("**Affected Resources** (");
                assert_eq!(is_named, !group_by.is_empty(), "{case}: {reason}");
            }
        }
    }
    Ok(())
}
