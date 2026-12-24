//! Formulas of the metric monitors, end to end: what a monitor of a success rate says while
//! nothing succeeds, and what else must not keep a monitor silent. And sums, which are those of
//! one step of the window.

use crate::anomalies::Project;
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// A step over the ten minutes before now that sums metrics, called `a`, `b` and so on, and works
/// out `f` from them.
fn sums(service: Uuid, metrics: &[&str], formula: &str) -> Value {
    let queries: Vec<Value> = metrics
        .iter()
        .zip(["a", "b", "c"])
        .map(|(metric, alias)| {
            json!({
                "metricAliasData": { "metricVariable": alias },
                "metricQueryData": {
                    "filterData": { "metricName": metric, "aggegationType": "Sum" }
                }
            })
        })
        .collect();
    json!({
        "rollingTime": "Past 10 Minutes",
        "telemetryServiceIds": [service.to_string()],
        "metricViewConfig": {
            "queryConfigs": queries,
            "formulaConfigs": [{
                "metricAliasData": { "metricVariable": "f" },
                "metricFormulaData": { "metricFormula": formula }
            }]
        }
    })
}

fn when(alias: &str, filter_type: &str, value: f64) -> Value {
    json!({
        "checkOn": "Metric Value",
        "filterType": filter_type,
        "value": value.to_string(),
        "metricMonitorOptions": { "metricAlias": alias, "metricAggregationType": "Any Value" }
    })
}

/// What the catalogue says of the metrics: that all but one count.
async fn seed_catalogue(project: &Project) -> TestResult {
    for (name, is_monotonic, temporality) in [
        ("requests.all", Some(true), Some("Delta")),
        ("requests.good", Some(true), Some("Delta")),
        ("requests.failed", Some(true), Some("Delta")),
        ("requests.none", Some(true), Some("Delta")),
        ("requests.open", None, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "MetricType" (
                   "_id", "version", "projectId", "name", "isMonotonic", "aggregationTemporality"
               ) VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project.seeded.project_id)
        .bind(name)
        .bind(is_monotonic)
        .bind(temporality)
        .execute(&project.pool)
        .await?;
    }
    Ok(())
}

/// Ten seconds into the minute that many minutes ago.
fn in_minute(project: &Project, minutes_ago: i64) -> DateTime<Utc> {
    project.now
        - ChronoDuration::seconds(i64::from(project.now.second()))
        - ChronoDuration::nanoseconds(i64::from(project.now.nanosecond()))
        - ChronoDuration::minutes(minutes_ago)
        + ChronoDuration::seconds(10)
}

/// Twenty requests a minute: all of them good until five minutes ago, and none since.
async fn seed_requests(project: &Project, service: Uuid) -> TestResult {
    seed_catalogue(project).await?;
    let point = |name: &str, value: f64, at: DateTime<Utc>| {
        let point = json!({ "name": name, "metricPointType": "Sum", "value": value });
        project.row(service, "time", at, point)
    };
    let mut rows = Vec::new();
    for minutes in 1..=9 {
        let at = in_minute(project, minutes);
        rows.push(point("requests.all", 20.0, at));
        if minutes > 5 {
            rows.push(point("requests.good", 20.0, at));
            rows.push(point("requests.open", 3.0, at));
        }
    }
    project.insert("MetricItemV3", &rows).await
}

/// While every request fails nothing sends a point of the good ones: their share is 0% then, not
/// "no data". A gauge that nobody read is no 0, and a sum that is judged itself has no point.
#[tokio::test]
async fn a_success_rate_alerts_while_every_request_fails() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    seed_requests(&project, service).await?;

    let good = ["requests.good", "requests.all"];
    let open = ["requests.open", "requests.all"];
    for (metrics, formula, condition, incidents, case) in [
        (
            good,
            "$a / $b * 100",
            when("f", "Less Than", 50.0),
            1,
            "a share of 0%",
        ),
        (
            good,
            "$b - $a",
            when("f", "Greater Than", 19.0),
            1,
            "all of them failed",
        ),
        (
            good,
            "$a / $b * 100",
            when("f", "Greater Than", 100.0),
            0,
            "never more than all",
        ),
        (
            good,
            "$a / $b * 100",
            when("a", "Less Than", 20.0),
            0,
            "the sum itself has no point",
        ),
        (
            open,
            "$a / $b * 100",
            when("f", "Less Than", 15.0),
            0,
            "a gauge that was not read",
        ),
        (
            ["requests.none", "requests.all"],
            "$a / $b * 100",
            when("f", "Less Than", 50.0),
            1,
            "of what never was good",
        ),
    ] {
        let step = ("metricMonitor", sums(service, &metrics, formula));
        let opened = project
            .incidents_of(monitor_type::METRICS, step, condition)
            .await?;
        assert_eq!(opened, incidents, "{metrics:?}, {formula}: {case}");
    }
    Ok(())
}

/// Errors by service, divided by requests that say no "by service": the errors of a small service
/// were divided by the requests of all, so a service that failed most of its requests was fine.
/// And errors by service and region had no requests at all beside them.
#[tokio::test]
async fn the_queries_of_a_formula_are_grouped_by_the_keys_of_all() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let at = project.now - ChronoDuration::minutes(3);
    let point = |name: &str, of_service: &str, value: f64| {
        let point = json!({
            "name": name,
            "metricPointType": "Sum",
            "value": value,
            "attributes": { "peer.service": of_service, "region": "eu" },
        });
        project.row(service, "time", at, point)
    };
    let rows = [
        point("requests.all", "search", 990.0),
        point("requests.all", "checkout", 10.0),
        point("requests.failed", "search", 1.0),
        point("requests.failed", "checkout", 8.0),
    ];
    project.insert("MetricItemV3", &rows).await?;

    let by_service = json!(["peer.service"]);
    let by_both = json!(["peer.service", "region"]);
    for (of_failed, of_all, labels) in [
        (
            &by_service,
            &json!([]),
            json!({ "peer.service": "checkout" }),
        ),
        (
            &json!([]),
            &by_service,
            json!({ "peer.service": "checkout" }),
        ),
        (
            &by_service,
            &by_both,
            json!({ "peer.service": "checkout", "region": "eu" }),
        ),
    ] {
        let mut step = sums(
            service,
            &["requests.failed", "requests.all"],
            "$a / $b * 100",
        );
        for (place, keys) in [of_failed, of_all].into_iter().enumerate() {
            let query = &mut step["metricViewConfig"]["queryConfigs"][place];
            query["metricQueryData"]["groupByAttributeKeys"] = keys.clone();
        }
        let monitor = project
            .monitor(
                monitor_type::METRICS,
                ("metricMonitor", step),
                when("f", "Greater Than", 50.0),
            )
            .await?;
        let judged = project.judge(monitor, project.now).await?;
        let opened: Vec<Value> =
            sqlx::query_scalar(r#"SELECT "seriesLabels" FROM "Incident" WHERE "_id" = ANY($1)"#)
                .bind(&judged.incidents_opened)
                .fetch_all(&project.pool)
                .await?;
        assert_eq!(opened, [labels], "{of_failed} and {of_all}");
    }
    Ok(())
}

/// The requests of a minute and how many of them failed, by how many minutes ago it was.
type Traffic = fn(i64) -> (i64, i64);

/// A hundred requests a minute, and what a monitor says of the share that was good or failed.
/// Nothing sends a point of a count that did not move, so whatever is missing is 0: every minute
/// of an outage counts, and so does every minute without a failure.
#[tokio::test]
async fn the_share_of_good_and_of_failed_requests_is_that_of_every_minute() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    seed_catalogue(&project).await?;
    let is_down: Traffic = |minutes| (100, if minutes <= 10 { 100 } else { 0 });
    let was_down: Traffic = |minutes| (100, if (4..=13).contains(&minutes) { 100 } else { 0 });
    let fails_at_times: Traffic = |minutes| (100, if minutes % 3 == 0 { 100 } else { 0 });
    let fails_a_little: Traffic = |minutes| (100, if minutes % 2 == 0 { 20 } else { 0 });
    let counts_apart: Traffic = |minutes| if minutes % 2 == 0 { (100, 0) } else { (0, 100) };
    let good_below = |share: f64| ("requests.good", "Less Than", share);
    let failed_over = |share: f64| ("requests.failed", "Greater Than", share);
    for (name, traffic, rules) in [
        (
            "down for ten minutes",
            is_down,
            vec![
                (good_below(95.0), "All Values", 5, 1),
                (good_below(95.0), "Any Value", 5, 1),
                (good_below(95.0), "Average", 5, 1),
                (good_below(95.0), "Average", 15, 1),
            ],
        ),
        (
            "good again after ten minutes",
            was_down,
            vec![
                (good_below(95.0), "Average", 15, 1),
                (good_below(95.0), "Any Value", 15, 1),
                (failed_over(50.0), "Average", 15, 1),
            ],
        ),
        (
            "one bad minute in three",
            fails_at_times,
            vec![
                (good_below(95.0), "Average", 15, 1),
                (good_below(95.0), "Any Value", 15, 1),
                (failed_over(50.0), "Average", 15, 0),
                (failed_over(5.0), "All Values", 15, 0),
            ],
        ),
        (
            "a few errors in every second minute",
            fails_a_little,
            vec![
                (failed_over(5.0), "All Values", 5, 0),
                (failed_over(5.0), "All Values", 15, 0),
                (failed_over(15.0), "Any Value", 5, 1),
            ],
        ),
        (
            "failures that are counted in other minutes than the requests",
            counts_apart,
            vec![
                (failed_over(5.0), "Any Value", 15, 0),
                (failed_over(5.0), "All Values", 15, 0),
                (failed_over(5.0), "Average", 15, 0),
            ],
        ),
    ] {
        // Alone, and as one of two routes, of which the other never fails.
        for keys in [json!([]), json!(["http.route"])] {
            let service = Uuid::new_v4();
            let is_grouped = keys != json!([]);
            let mut rows = Vec::new();
            for minutes in 1..=20 {
                let mut count = |metric: &str, route: &str, number: i64| {
                    if number > 0 {
                        let point = json!({
                            "name": metric,
                            "metricPointType": "Sum",
                            "value": number,
                            "attributes": { "http.route": route },
                        });
                        let at = in_minute(&project, minutes);
                        rows.push(project.row(service, "time", at, point));
                    }
                };
                let (all, failed) = traffic(minutes);
                count("requests.all", "/pay", all);
                count("requests.failed", "/pay", failed);
                count("requests.good", "/pay", all - failed);
                if is_grouped {
                    count("requests.all", "/help", 100);
                    count("requests.good", "/help", 100);
                }
            }
            project.insert("MetricItemV3", &rows).await?;
            for ((metric, comparison, share), measured, minutes, incidents) in &rules {
                let mut step = sums(service, &[*metric, "requests.all"], "$a / $b * 100");
                step["rollingTime"] = json!(format!("Past {minutes} Minutes"));
                for place in 0..2 {
                    let query = &mut step["metricViewConfig"]["queryConfigs"][place];
                    query["metricQueryData"]["groupByAttributeKeys"] = keys.clone();
                }
                let mut condition = when("f", comparison, *share);
                condition["metricMonitorOptions"]["metricAggregationType"] = json!(measured);
                let opened = project
                    .incidents_of(monitor_type::METRICS, ("metricMonitor", step), condition)
                    .await?;
                assert_eq!(
                    opened, *incidents,
                    "{name}, by {keys}: {metric} {comparison} {share}, {measured}, {minutes} min"
                );
            }
        }
    }
    Ok(())
}

/// A formula that is cut off has no data. The queries beside it are judged all the same, as they
/// are when a formula reads a query there is not.
#[tokio::test]
async fn a_formula_that_cannot_be_read_does_not_silence_the_monitor() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    seed_requests(&project, service).await?;
    for formula in ["$a / (", "$z * 2"] {
        let step = sums(service, &["requests.all"], formula);
        for (alias, incidents) in [("a", 1), ("f", 0)] {
            let opened = project
                .incidents_of(
                    monitor_type::METRICS,
                    ("metricMonitor", step.clone()),
                    when(alias, "Greater Than", 10.0),
                )
                .await?;
            assert_eq!(opened, incidents, "{formula}: {alias}");
        }
    }
    Ok(())
}

/// A cloud writes no point for a period without a failure. The total of a whole window is 0 then,
/// and the errors that were counted beside it are not hidden by it.
#[tokio::test]
async fn a_whole_window_without_a_point_adds_nothing_to_a_formula() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    seed_requests(&project, service).await?;
    let mut step = sums(service, &["requests.none", "requests.all"], "$a + $b");
    step["aggregatesWholeWindow"] = json!(true);
    for (condition, incidents) in [
        (when("f", "Greater Than", 100.0), 1),
        (when("a", "Equal To", 0.0), 1),
        (when("a", "Greater Than", 0.0), 0),
    ] {
        let opened = project
            .incidents_of(
                monitor_type::METRICS,
                ("metricMonitor", step.clone()),
                condition.clone(),
            )
            .await?;
        assert_eq!(opened, incidents, "{condition}");
    }
    Ok(())
}

/// A threshold on a sum is read off a chart, whose steps get wider with the window: 100 every
/// five minutes are 300 a step over a day, 600 over two, and 28,800 over a month.
#[tokio::test]
async fn a_sum_is_that_of_a_step_as_wide_as_the_steps_of_the_chart() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let kept_until = project.now + ChronoDuration::days(30);
    let five_minutes = ChronoDuration::minutes(5).num_milliseconds();
    let last = project.now.timestamp_millis() / five_minutes * five_minutes;
    // Of 25 days, two whole weeks among them.
    let mut rows = Vec::new();
    for steps_ago in 1..=(25 * 24 * 12) {
        let at = DateTime::from_timestamp_millis(last - steps_ago * five_minutes).ok_or("time")?;
        let point = json!({
            "name": "orders",
            "metricPointType": "Sum",
            "value": 100.0,
            "retentionDate": kept_until.format("%Y-%m-%d %H:%M:%S").to_string(),
        });
        rows.push(project.row(service, "time", at, point));
    }
    project.insert("MetricItemV3", &rows).await?;

    for (window, of_a_step) in [
        ("Past 3 Hours", 100.0),
        ("Past 6 Hours", 100.0),
        ("Past 1 Day", 300.0),
        ("Past 2 Days", 600.0),
        ("Past 7 Days", 1_200.0),
        ("Past 30 Days", 28_800.0),
        // From Monday to Sunday.
        ("Past 60 Days", 201_600.0),
        ("Past 90 Days", 201_600.0),
    ] {
        let mut step = sums(service, &["orders"], "$a");
        step["rollingTime"] = json!(window);
        for (value, incidents) in [(of_a_step - 1.0, 1), (of_a_step, 0)] {
            let opened = project
                .incidents_of(
                    monitor_type::METRICS,
                    ("metricMonitor", step.clone()),
                    when("a", "Greater Than", value),
                )
                .await?;
            assert_eq!(opened, incidents, "{window}: more than {value}");
        }
    }
    Ok(())
}

/// Prometheus exporters do not declare what unit a metric is in, and Docker declares a ratio and
/// sends 0 to 100. The threshold is converted from the unit that the catalogue of the monitor's
/// platform has: compared as it is typed, "less than 50 GB" is never true of a number of bytes.
#[tokio::test]
async fn a_threshold_is_converted_from_the_unit_of_the_platforms_catalogue() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let (volume, memory, container) = (
        "netapp_volume_size_available",
        "system.memory.utilization",
        "container.memory.percent",
    );
    sqlx::query(
        r#"INSERT INTO "MetricType" ("_id", "version", "projectId", "name", "unit")
           VALUES ($1, 1, $2, $3, '1')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.seeded.project_id)
    .bind(container)
    .execute(&project.pool)
    .await?;
    let read_at = project.now - ChronoDuration::seconds(90);
    let rows: Vec<Value> = [
        (volume, 40_000_000_000.0),
        (memory, 0.95),
        (container, 85.0),
    ]
    .into_iter()
    .map(|(name, value)| {
        let gauge = json!({
            "name": name,
            "metricPointType": "Gauge",
            "value": value,
            "attributes": { "resource.container.runtime": "docker" },
        });
        project.row(service, "time", read_at, gauge)
    })
    .collect();
    project.insert("MetricItemV3", &rows).await?;

    for (monitor_type, metric, filter_type, value, unit, incidents) in [
        (
            monitor_type::STORAGE_ARRAY,
            volume,
            "Less Than",
            50.0,
            "GB",
            1,
        ),
        (
            monitor_type::STORAGE_ARRAY,
            volume,
            "Less Than",
            30.0,
            "GB",
            0,
        ),
        (monitor_type::HOST, memory, "Greater Than", 90.0, "%", 1),
        (monitor_type::HOST, memory, "Greater Than", 96.0, "%", 0),
        (
            monitor_type::DOCKER,
            container,
            "Greater Than",
            80.0,
            "%",
            1,
        ),
        (
            monitor_type::DOCKER,
            container,
            "Greater Than",
            90.0,
            "%",
            0,
        ),
    ] {
        let step = ("metricMonitor", sums(service, &[metric], "$a"));
        let mut condition = when("a", filter_type, value);
        condition["metricMonitorOptions"]["thresholdUnit"] = json!(unit);
        let opened = project.incidents_of(monitor_type, step, condition).await?;
        assert_eq!(
            opened, incidents,
            "{monitor_type}: {metric} {filter_type} {value} {unit}"
        );
    }
    Ok(())
}

/// A check judges a hundred series of a PromQL expression. Queues whose incident is open are
/// among them however many are named before them: left out, they would read as recovered.
#[tokio::test]
async fn a_promql_series_with_an_open_incident_is_always_judged() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let queues = |name: &str, count: usize, size: f64, read_at: DateTime<Utc>| -> Vec<Value> {
        let of_queue = |number| {
            let gauge = json!({
                "name": "queue_size",
                "metricPointType": "Gauge",
                "value": size,
                "attributes": { "queue": format!("{name}-{number:03}") },
            });
            project.row(service, "time", read_at, gauge)
        };
        (0..count).map(of_queue).collect()
    };
    let step = json!({
        "rollingTime": "Past 1 Minute",
        "queryLanguage": "PromQL",
        "promQLQuery": "queue_size",
        "metricViewConfig": { "queryConfigs": [] },
    });
    let condition = when("a", "Greater Than", 100.0);
    let monitor = project
        .monitor(monitor_type::METRICS, ("metricMonitor", step), condition)
        .await?;

    // Fifty of them have an incident each, and one more stands for the other ten.
    let start = project.now;
    let reading = start - ChronoDuration::seconds(45);
    let too_long = queues("zones", 60, 900.0, reading);
    project.insert("MetricItemV3", &too_long).await?;
    let judged = project.judge(monitor, start).await?;
    assert_eq!(judged.incidents_opened.len(), 51);

    let named_before = queues("orders", 150, 1.0, reading);
    project.insert("MetricItemV3", &named_before).await?;
    let later = start + ChronoDuration::seconds(5);
    let judged = project.judge(monitor, later).await?;
    assert_eq!(judged.incidents_opened.len(), 0);
    assert_eq!(judged.incidents_resolved.len(), 0);

    let back = start + ChronoDuration::minutes(10);
    let reading = back - ChronoDuration::seconds(45);
    let mut all = queues("orders", 150, 1.0, reading);
    all.extend(queues("zones", 60, 1.0, reading));
    project.insert("MetricItemV3", &all).await?;
    let judged = project.judge(monitor, back).await?;
    assert_eq!(judged.incidents_resolved.len(), 51);
    assert!(judged.status_changed_to.is_some());
    Ok(())
}

/// The form keeps the PromQL query of a step that is written with the query builder again, and
/// the builder's queries of one that is written in PromQL. The monitor went on being judged by
/// the PromQL query, whatever the form showed.
#[tokio::test]
async fn a_step_is_judged_by_the_language_it_is_written_in() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let gauge = |name: &str, value: i64| {
        let gauge = json!({ "name": name, "metricPointType": "Gauge", "value": value });
        let at = project.now - ChronoDuration::seconds(45);
        project.row(Uuid::nil(), "time", at, gauge)
    };
    let points = [gauge("queue_size", 900), gauge("failures", 0)];
    project.insert("MetricItemV3", &points).await?;
    let of_queue = json!({
        "metricAliasData": { "metricVariable": "a" },
        "metricQueryData": {
            "filterData": { "metricName": "queue_size", "aggegationType": "Max" },
        },
    });
    for (language, incidents) in [
        (Some("Builder"), 1),
        // A step from before a monitor could be written in PromQL.
        (None, 1),
        (Some("PromQL"), 0),
    ] {
        let step = json!({
            "rollingTime": "Past 1 Minute",
            "queryLanguage": language,
            "promQLQuery": "failures",
            "metricViewConfig": { "queryConfigs": [of_queue] },
        });
        let too_long = when("a", "Greater Than", 100.0);
        let opened = project
            .incidents_of(monitor_type::METRICS, ("metricMonitor", step), too_long)
            .await?;
        assert_eq!(opened, incidents, "{language:?}");
    }
    Ok(())
}
