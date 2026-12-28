//! A Metrics monitor on what OneUptime measures of its own incidents. Those points are corrected
//! and deleted after they were written, so they are kept in a table of their own: a monitor reads
//! them as the explorer's chart does.

use crate::anomalies::{unusual, Project};
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use ou_db_ch::{
    replace_entity_mutable_metrics, AggregateRequest, AggregationInterval, AggregationType,
    MetricRollupRouter, MetricRoutingHints, MutableMetricPoint,
};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const COUNT: &str = "oneuptime.incident.count";
const TIME_TO_ACKNOWLEDGE: &str = "oneuptime.incident.time-to-acknowledge";
/// What a project measures itself, by an event of its own.
const TIME_TO_MITIGATE: &str = "oneuptime.incident.measurement.time-to-mitigate";
const MEASURED: [&str; 3] = [COUNT, TIME_TO_ACKNOWLEDGE, TIME_TO_MITIGATE];

/// Writes what is measured of an incident now, in the place of what was: a metric, when, and how
/// much. An incident that is deleted has nothing.
async fn measure(
    project: &Project,
    incident: Uuid,
    severity: &str,
    measured: &[(&str, DateTime<Utc>, f64)],
) -> Result<(), TestError> {
    let point = |&(name, time, value): &(&str, DateTime<Utc>, f64)| MutableMetricPoint {
        name: name.to_string(),
        metric_point_id: format!("incident:{incident}"),
        metric_point_type: "Sum".to_string(),
        time,
        value,
        attributes: BTreeMap::from([("severityName".to_string(), severity.to_string())]),
    };
    let points: Vec<MutableMetricPoint> = measured.iter().map(point).collect();
    replace_entity_mutable_metrics(
        &project.clickhouse,
        &project.seeded.project_id.to_string(),
        "Incident",
        &incident.to_string(),
        &MEASURED.map(str::to_string),
        &points,
        180,
    )
    .await?;
    Ok(())
}

/// A step that reads a metric over the past hour as one value.
fn over_the_past_hour(
    metric: &str,
    aggregation: &str,
    severity: Option<&str>,
    group_by: &[&str],
) -> (&'static str, Value) {
    let attributes = severity.map_or_else(|| json!({}), |name| json!({ "severityName": name }));
    let config = json!({
        "rollingTime": "Past 1 Hour",
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": {
                    "filterData": {
                        "metricName": metric, "aggegationType": aggregation, "attributes": attributes,
                    },
                    "groupByAttributeKeys": group_by,
                },
            }],
        },
        "aggregatesWholeWindow": true,
    });
    ("metricMonitor", config)
}

fn is(filter_type: &str, value: f64) -> Value {
    json!({
        "checkOn": "Metric Value", "filterType": filter_type, "value": value,
        "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": "Any Value" },
    })
}

/// What a monitor that is made now reads.
async fn read_by_monitor(project: &Project, step: (&str, Value)) -> Result<Option<f64>, TestError> {
    let any = is("Greater Than", -1.0);
    let monitor = project.monitor(monitor_type::METRICS, step, any).await?;
    project.judge(monitor, project.now).await?;
    let check = project.log_of_check(monitor, project.now).await?;
    let read = check.pointer("/metricResult/0/data/0/value");
    Ok(read.and_then(Value::as_f64))
}

/// What the explorer's chart shows of a metric over the same hour.
async fn read_by_chart(
    project: &Project,
    metric: &str,
    aggregation_type: AggregationType,
    severity: Option<&str>,
) -> Result<Option<f64>, TestError> {
    let start = project.now - ChronoDuration::hours(1);
    let mut query = json!({
        "projectId": project.seeded.project_id.to_string(),
        "name": metric,
        "time": {
            "_type": "InBetween",
            "startValue": start.to_rfc3339(),
            "endValue": project.now.to_rfc3339(),
        },
    });
    if let Some(severity) = severity {
        query["attributes"] = json!({ "severityName": severity });
    }
    let request = AggregateRequest {
        query: query.as_object().cloned().unwrap_or_default(),
        start_timestamp: start,
        end_timestamp: project.now,
        aggregation_type,
        aggregate_column_name: "value".to_owned(),
        aggregation_timestamp_column_name: "time".to_owned(),
        aggregation_interval: Some(AggregationInterval::Total),
        timezone: None,
        group_by: Vec::new(),
        group_by_attribute_keys: Vec::new(),
        include_sample_attributes: false,
        top_k: None,
        sort: Vec::new(),
        limit: 10,
        skip: 0,
    };
    let plan = MetricRollupRouter::new(project.clickhouse.database())
        .route_aggregate(&request, &MetricRoutingHints::default())?;
    let rows = project
        .clickhouse
        .query_statement_json_values(&plan.compiled.statement, &plan.compiled.settings)
        .await?;
    let value = rows.first().and_then(|row| row.get("value"));
    let as_text = || value.and_then(Value::as_str)?.parse().ok();
    Ok(value.and_then(Value::as_f64).or_else(as_text))
}

/// "An incident took longer than 15 minutes to be acknowledged" and "more than two incidents in
/// an hour" read nothing at any check. A correction and a deletion count at the next one.
#[tokio::test]
async fn an_incident_counts_as_it_is_now() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let ago = |minutes: i64| project.now - ChronoDuration::minutes(minutes);
    let [slow, quick, other, older] = [(); 4].map(|()| Uuid::new_v4());
    for (incident, severity, declared, seconds) in [
        (slow, "Critical", 50, 1_200.0),
        (quick, "Critical", 40, 300.0),
        (other, "Major", 30, 240.0),
        (older, "Major", 90, 9_000.0),
    ] {
        let measured = [
            (COUNT, ago(declared), 1.0),
            (TIME_TO_ACKNOWLEDGE, ago(declared - 5), seconds),
            (TIME_TO_MITIGATE, ago(declared - 10), seconds * 2.0),
        ];
        measure(&project, incident, severity, &measured).await?;
    }

    let opens = async |metric: &str, aggregation: &str, above: f64| {
        let step = over_the_past_hour(metric, aggregation, None, &[]);
        let is_above = is("Greater Than", above);
        project
            .incidents_of(monitor_type::METRICS, step, is_above)
            .await
    };
    assert_eq!(opens(TIME_TO_ACKNOWLEDGE, "Max", 900.0).await?, 1);
    assert_eq!(opens(TIME_TO_MITIGATE, "Max", 1_800.0).await?, 1);
    assert_eq!(opens(COUNT, "Sum", 2.0).await?, 1);
    assert_eq!(opens(COUNT, "Sum", 3.0).await?, 0);

    let reads_as_the_chart = async || {
        for (metric, severity) in [
            (COUNT, None),
            (TIME_TO_ACKNOWLEDGE, None),
            (TIME_TO_ACKNOWLEDGE, Some("Critical")),
            (TIME_TO_MITIGATE, Some("Major")),
        ] {
            for (name, aggregation) in [
                ("Avg", AggregationType::Avg),
                ("Sum", AggregationType::Sum),
                ("Min", AggregationType::Min),
                ("Max", AggregationType::Max),
                ("Count", AggregationType::Count),
                ("P50", AggregationType::P50),
                ("P95", AggregationType::P95),
            ] {
                let step = over_the_past_hour(metric, name, severity, &[]);
                let monitor = read_by_monitor(&project, step).await?;
                let chart = read_by_chart(&project, metric, aggregation, severity).await?;
                let case = format!("{name} of {metric}, severity {severity:?}");
                assert!(chart.is_some(), "{case}");
                assert_eq!(monitor, chart, "{case}");
            }
        }
        Ok::<(), TestError>(())
    };
    reads_as_the_chart().await?;

    // Its time was wrong, and with it when it was acknowledged.
    let corrected = [
        (COUNT, ago(50), 1.0),
        (TIME_TO_ACKNOWLEDGE, ago(48), 120.0),
        (TIME_TO_MITIGATE, ago(46), 240.0),
    ];
    measure(&project, slow, "Critical", &corrected).await?;
    assert_eq!(opens(TIME_TO_ACKNOWLEDGE, "Max", 900.0).await?, 0);
    assert_eq!(opens(COUNT, "Sum", 2.0).await?, 1);
    reads_as_the_chart().await?;

    measure(&project, quick, "Critical", &[]).await?;
    assert_eq!(opens(COUNT, "Sum", 2.0).await?, 0);
    assert_eq!(opens(COUNT, "Sum", 1.0).await?, 1);
    reads_as_the_chart().await
}

/// One incident is opened for each severity with too many of them, and none for the others.
#[tokio::test]
async fn incidents_are_counted_by_what_they_say_of_themselves() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for (severity, count) in [("Critical", 3), ("Major", 1)] {
        for number in 0..count {
            let declared = project.now - ChronoDuration::minutes(10 + number);
            let measured = [(COUNT, declared, 1.0)];
            measure(&project, Uuid::new_v4(), severity, &measured).await?;
        }
    }
    let step = over_the_past_hour(COUNT, "Sum", None, &["severityName"]);
    let too_many = is("Greater Than", 2.0);
    let monitor = project
        .monitor(monitor_type::METRICS, step, too_many)
        .await?;
    let judged = project.judge(monitor, project.now).await?;
    let severities: Vec<String> = sqlx::query_scalar(
        r#"SELECT "seriesLabels" ->> 'severityName' FROM "Incident" WHERE "_id" = ANY($1)"#,
    )
    .bind(&judged.incidents_opened)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(severities, ["Critical"]);
    Ok(())
}

/// What is normal is learned from the points themselves: the hourly rollup of all other metrics
/// has none of them.
#[tokio::test]
async fn what_is_normal_for_incidents_is_learned_from_them() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let reading = project.now - ChronoDuration::seconds(90);
    let hour = reading
        - ChronoDuration::minutes(i64::from(reading.minute()))
        - ChronoDuration::seconds(i64::from(reading.second()));
    for weeks in [1, 2] {
        for number in 0..12 {
            let at = hour - ChronoDuration::weeks(weeks) + ChronoDuration::minutes(5 * number);
            let seconds = 300.0 + (number % 5 - 2) as f64;
            let measured = [
                (TIME_TO_ACKNOWLEDGE, at, seconds),
                (TIME_TO_MITIGATE, at, seconds),
            ];
            measure(&project, Uuid::new_v4(), "Critical", &measured).await?;
        }
    }
    let measured = [
        (TIME_TO_ACKNOWLEDGE, reading, 1_500.0),
        (TIME_TO_MITIGATE, reading, 301.0),
    ];
    measure(&project, Uuid::new_v4(), "Critical", &measured).await?;

    for (metric, group_by, opened) in [
        (TIME_TO_ACKNOWLEDGE, &[][..], 1),
        (TIME_TO_ACKNOWLEDGE, &["severityName"], 1),
        (TIME_TO_MITIGATE, &[], 0),
    ] {
        let config = json!({
            "rollingTime": "Past 5 Minutes",
            "metricViewConfig": { "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": {
                    "filterData": { "metricName": metric, "aggegationType": "Avg" },
                    "groupByAttributeKeys": group_by,
                },
            }] },
        });
        let is_unusual = unusual("Metric Value", "Anomalously High");
        let of_it = project
            .incidents_of(monitor_type::METRICS, ("metricMonitor", config), is_unusual)
            .await?;
        assert_eq!(of_it, opened, "{metric} by {group_by:?}");
    }
    Ok(())
}

/// A check that asks how fresh the data is judges these by their own times: nothing else has
/// been written of them.
#[tokio::test]
async fn an_average_of_incidents_is_judged_while_nothing_new_happens() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for minutes in [50, 40] {
        let at = project.now - ChronoDuration::minutes(minutes);
        let measured = [(TIME_TO_ACKNOWLEDGE, at, 1_200.0)];
        measure(&project, Uuid::new_v4(), "Critical", &measured).await?;
    }
    let config = json!({
        "rollingTime": "Past 1 Hour",
        "metricViewConfig": { "queryConfigs": [{
            "metricAliasData": { "metricVariable": "a" },
            "metricQueryData": {
                "filterData": { "metricName": TIME_TO_ACKNOWLEDGE, "aggegationType": "Avg" },
            },
        }] },
    });
    let mut above = is("Greater Than", 900.0);
    above["metricMonitorOptions"]["metricAggregationType"] = json!("Average");
    let opened = project
        .incidents_of(monitor_type::METRICS, ("metricMonitor", config), above)
        .await?;
    assert_eq!(opened, 1);
    Ok(())
}
