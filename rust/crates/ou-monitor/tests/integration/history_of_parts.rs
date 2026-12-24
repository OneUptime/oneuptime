//! The earlier checks of a device's ports as ClickHouse answers for them: of all of them at once,
//! as a criteria on every port is judged (issue #17744), and of one at a time.

use chrono::{DateTime, Duration as ChronoDuration, SubsecRound, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_monitor::history::{
    CheckComparison, CheckCondition, CheckQuery, ClickHouseMonitorSeriesReader,
    InterfaceHistoryQuery, MonitorSeriesReader, MonitorStepSeriesScope,
};
use ou_monitor::monitor_metrics::{names, MonitorMetricPoint};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const PORT: &str = "interfaceName";
const STEP: &str = "step";
const PROJECT: Uuid = Uuid::from_u128(1);
const MONITOR: Uuid = Uuid::from_u128(2);

/// How much of its speed `port` used at `time`, as a check of `monitor` wrote it down.
fn used(monitor: Uuid, port: Option<&str>, time: DateTime<Utc>, value: f64) -> MonitorMetricPoint {
    let mut attributes = BTreeMap::from([("monitorStepId".to_string(), STEP.to_string())]);
    if let Some(port) = port {
        attributes.insert(PORT.to_string(), port.to_string());
    }
    MonitorMetricPoint {
        project_id: PROJECT,
        primary_entity_id: monitor,
        primary_entity_type: "Monitor",
        name: names::SNMP_INTERFACE_UTILIZATION.to_string(),
        point_type: "Gauge",
        time,
        value,
        attributes,
        monitor_step_id: Some(STEP.to_string()),
        retention_days: 30,
    }
}

/// What the database keeps of `values` to say what one more of them makes of `percentile`: those
/// around its place.
fn at_percentile(values: &[f64], percentile: f64) -> Vec<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let place = (percentile / 100.0 * values.len() as f64).floor() as usize;
    let first = place.saturating_sub(1);
    let around = sorted.iter().skip(first).take(place + 2 - first);
    around.copied().collect()
}

#[tokio::test]
async fn read_together_the_checks_of_a_port_say_what_they_say_alone() -> TestResult {
    let Some((_database, clickhouse)) = fresh_clickhouse_tables(&["MetricItemV3"]).await? else {
        return Ok(());
    };
    let reader = ClickHouseMonitorSeriesReader::new(clickhouse);
    let now = Utc::now().trunc_subsecs(3);
    let mut points = Vec::new();
    let ports: Vec<String> = (0..40).map(|port| format!("Gi1/{port}")).collect();
    for (at, port) in ports.iter().enumerate() {
        // From none to a dozen checks, at times of their own.
        for check in 0..at % 13 {
            let time = now - ChronoDuration::seconds((check * 47 + at) as i64);
            let value = ((at * 31 + check * 17) % 100) as f64;
            points.push(used(MONITOR, Some(port), time, value));
            // Neither of these is a check of the port in the window.
            points.push(used(Uuid::from_u128(3), Some(port), time, 1_000.0));
            let long_ago = now - ChronoDuration::hours(2);
            points.push(used(MONITOR, Some(port), long_ago, 1_000.0));
        }
    }
    points.push(used(MONITOR, None, now, 77.0));
    reader.write_monitor_metrics(&points).await?;

    let step = json!({ "value": { "monitorStepsInstanceArray": [{ "value": { "id": STEP } }] } });
    let scope = MonitorStepSeriesScope::for_step(STEP, &step);
    let query = CheckQuery {
        project_id: PROJECT,
        monitor_id: MONITOR,
        metric_name: names::SNMP_INTERFACE_UTILIZATION,
        from: now - ChronoDuration::minutes(10),
        to: now,
        step_scope: Some(&scope),
        attributes: &[],
    };
    let above = CheckCondition {
        comparison: CheckComparison::GreaterThan,
        threshold: 50.0,
        units: 1.0,
    };
    let mut windows = Vec::new();
    for percentile in [None, Some(5.0), Some(50.0), Some(95.0), Some(99.9)] {
        let together = reader.read_window_of_each(&query, PORT, percentile).await?;
        windows.push((percentile, together.ok_or("they are read together")?));
    }
    let summaries = reader
        .summarize_checks_of_each(&query, PORT, &above)
        .await?;
    let summaries = summaries.ok_or("they are read together")?;
    let previous = reader.read_previous_check_of_each(&query, PORT).await?;
    let previous = previous.ok_or("they are read together")?;

    for (at, port) in ports.iter().enumerate() {
        let attributes = [(PORT.to_string(), port.clone())];
        let of_port = CheckQuery {
            attributes: &attributes,
            ..query
        };
        let checks = reader.read_checks(&of_port).await?;
        assert_eq!(checks.len(), at % 13, "{port}");
        let values: Vec<f64> = checks.iter().map(|check| check.value).collect();
        for (percentile, together) in &windows {
            let alone = reader
                .read_window_aggregate(
                    PROJECT,
                    MONITOR,
                    query.metric_name,
                    query.from,
                    query.to,
                    query.step_scope,
                    *percentile,
                    &attributes,
                )
                .await?;
            let window = together.get(port).cloned().unwrap_or_default();
            assert_eq!(window.values, alone, "{port} at {percentile:?}");
            let around = percentile.map(|percentile| at_percentile(&values, percentile));
            let around = around.unwrap_or_default();
            assert_eq!(window.at_percentile, around, "{port} at {percentile:?}");
        }
        let summary = summaries.get(port).cloned().unwrap_or_default();
        let alone = reader.summarize_checks(&of_port, &above).await?;
        assert_eq!(summary, alone, "{port}");
        let alone = reader.read_previous_check(&of_port).await?;
        assert_eq!(previous.get(port), alone.as_ref(), "{port}");
    }
    Ok(())
}

/// Issue #17787: probes used to write the name of a port in hex when it is not plain ASCII. The
/// checks of a port from before and after its probe was updated are read as those of one port.
#[tokio::test]
async fn a_port_keeps_its_history_when_its_name_becomes_readable() -> TestResult {
    const IN_HEX: &str = "42:c3:bc:72:6f";
    const AS_TEXT: &str = "Büro";
    let Some((_database, clickhouse)) = fresh_clickhouse_tables(&["MetricItemV3"]).await? else {
        return Ok(());
    };
    let reader = ClickHouseMonitorSeriesReader::new(clickhouse);
    let now = Utc::now().trunc_subsecs(3);
    let mut points = Vec::new();
    for (minutes_ago, port, value) in [
        (4, IN_HEX, 60.0),
        (3, IN_HEX, 70.0),
        (2, AS_TEXT, 80.0),
        (1, AS_TEXT, 10.0),
        (2, "Buro", 99.0),
    ] {
        let time = now - ChronoDuration::minutes(minutes_ago);
        points.push(used(MONITOR, Some(port), time, value));
    }
    for weeks_ago in [1, 2] {
        let time = now - ChronoDuration::weeks(weeks_ago);
        points.push(used(MONITOR, Some(IN_HEX), time, 15.0));
    }
    reader.write_monitor_metrics(&points).await?;

    let step = json!({ "value": { "monitorStepsInstanceArray": [{ "value": { "id": STEP } }] } });
    let scope = MonitorStepSeriesScope::for_step(STEP, &step);
    let attributes = [(PORT.to_string(), AS_TEXT.to_string())];
    let of_port = CheckQuery {
        project_id: PROJECT,
        monitor_id: MONITOR,
        metric_name: names::SNMP_INTERFACE_UTILIZATION,
        from: now - ChronoDuration::minutes(10),
        to: now,
        step_scope: Some(&scope),
        attributes: &attributes,
    };
    let of_all = CheckQuery {
        attributes: &[],
        ..of_port
    };
    let mut checks = reader.read_checks(&of_port).await?;
    checks.sort_by_key(|check| check.time);
    let values: Vec<f64> = checks.iter().map(|check| check.value).collect();
    assert_eq!(values, [60.0, 70.0, 80.0, 10.0]);

    let windows = reader.read_window_of_each(&of_all, PORT, None).await?;
    let windows = windows.ok_or("they are read together")?;
    let ports: Vec<&String> = windows.keys().collect();
    assert_eq!(ports, [IN_HEX, "Buro"]);
    let window = &windows[IN_HEX].values;
    assert_eq!((window.sample_count, window.max), (4, Some(80.0)));

    let above = CheckCondition {
        comparison: CheckComparison::GreaterThan,
        threshold: 50.0,
        units: 1.0,
    };
    let summaries = reader
        .summarize_checks_of_each(&of_all, PORT, &above)
        .await?;
    let summaries = summaries.ok_or("they are read together")?;
    assert_eq!(summaries[IN_HEX].match_count, 3);
    let alone = reader.summarize_checks(&of_port, &above).await?;
    assert_eq!(summaries[IN_HEX], alone);
    let previous = reader.read_previous_check_of_each(&of_all, PORT).await?;
    let previous = previous.ok_or("they are read together")?;
    assert_eq!(previous[IN_HEX].value, 10.0);

    let interfaces = BTreeSet::from([AS_TEXT]);
    let query = InterfaceHistoryQuery {
        project_id: PROJECT,
        monitor_id: MONITOR,
        step_scope: &scope,
        interfaces: &interfaces,
        measured_at: now,
        window_days: 14,
        min_samples: 1.0,
    };
    let known = reader.read_interface_baselines(&query).await?;
    let normal: Vec<(&str, f64)> = known
        .iter()
        .map(|(port, normal)| (port.as_str(), normal.mean))
        .collect();
    assert_eq!(normal, [(AS_TEXT, 15.0)]);
    Ok(())
}

/// More interfaces than one statement reads the history of.
#[tokio::test]
async fn what_is_normal_is_known_of_every_interface_of_a_large_device() -> TestResult {
    const PORTS: usize = 5_003;
    let Some((_database, clickhouse)) = fresh_clickhouse_tables(&["MetricItemV3"]).await? else {
        return Ok(());
    };
    let reader = ClickHouseMonitorSeriesReader::new(clickhouse);
    let now = Utc::now();
    let ports: Vec<String> = (0..PORTS).map(|port| format!("Gi1/{port}")).collect();
    let normal_of = |port: usize| (10 + port % 50) as f64;
    let mut points = Vec::with_capacity(2 * PORTS);
    for weeks_ago in [1, 2] {
        let time = now - ChronoDuration::weeks(weeks_ago);
        let of_port = |(at, port): (usize, &String)| used(MONITOR, Some(port), time, normal_of(at));
        points.extend(ports.iter().enumerate().map(of_port));
    }
    reader.write_monitor_metrics(&points).await?;

    let step = json!({ "value": { "monitorStepsInstanceArray": [{ "value": { "id": STEP } }] } });
    let scope = MonitorStepSeriesScope::for_step(STEP, &step);
    let mut interfaces: BTreeSet<&str> = ports.iter().map(String::as_str).collect();
    // It was plugged in just now.
    interfaces.insert("Gi1/new");
    let query = InterfaceHistoryQuery {
        project_id: PROJECT,
        monitor_id: MONITOR,
        step_scope: &scope,
        interfaces: &interfaces,
        measured_at: now,
        window_days: 14,
        min_samples: 1.0,
    };
    let known = reader.read_interface_baselines(&query).await?;
    assert_eq!(known.len(), PORTS);
    for (at, port) in ports.iter().enumerate() {
        let normal = known.get(port).ok_or("a baseline")?;
        assert!(normal.is_reliable, "{port}");
        assert_eq!(normal.mean, normal_of(at), "{port}");
    }
    Ok(())
}
