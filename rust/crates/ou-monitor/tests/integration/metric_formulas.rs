//! Formulas of the metric monitors, end to end: what a monitor of a success rate says while
//! nothing succeeds, and what else must not keep a monitor silent.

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
