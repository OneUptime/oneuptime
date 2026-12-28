//! Issue #17744: the checks of all ports or disks are read together, and each is judged on what
//! its own say.

use super::*;
use crate::criteria_types::percentile_of;
use crate::history::{InMemoryMonitorSeriesReader, WithThisCheck};
use crate::monitor_metrics::names;
use chrono::Duration as ChronoDuration;
use std::error::Error;
use std::sync::atomic::{AtomicUsize, Ordering};

type TestResult = Result<(), Box<dyn Error>>;

const METRIC: &str = names::SNMP_INTERFACE_UTILIZATION;
const STEP: &str = "step";

/// What the database keeps of `values` for a percentile: those around its place.
fn at_percentile(values: &[f64], percentile: f64) -> Vec<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let place = (percentile / 100.0 * values.len() as f64).floor() as usize;
    let first = place.saturating_sub(1);
    let last = (place + 1).min(sorted.len().saturating_sub(1));
    sorted
        .get(first..=last)
        .map(<[f64]>::to_vec)
        .unwrap_or_default()
}

#[test]
fn one_more_value_moves_a_percentile_as_among_all_values() -> TestResult {
    let mut seed = 0x9E37_79B9_u64;
    let mut roll = |sides: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % sides
    };
    for count in 0..60_usize {
        for percentile in [0.5, 1.0, 25.0, 50.0, 90.0, 95.0, 99.0, 99.9] {
            // Few different values, so that some are there more than once.
            let values: Vec<f64> = (0..count).map(|_| roll(12) as f64).collect();
            let sum: f64 = values.iter().sum();
            let mut window = WindowOfPart {
                values: WindowAggregate {
                    sample_count: count as u64,
                    avg: (count > 0).then_some(sum / count as f64),
                    sum: (count > 0).then_some(sum),
                    min: values.iter().copied().reduce(f64::min),
                    max: values.iter().copied().reduce(f64::max),
                    percentile_value: percentile_of(&values, Some(percentile)),
                },
                at_percentile: at_percentile(&values, percentile),
            };
            let one_more = roll(12) as f64;
            window.add(one_more, Some(percentile));

            let all: Vec<f64> = values.into_iter().chain([one_more]).collect();
            let expected = percentile_of(&all, Some(percentile)).ok_or("a percentile")?;
            let found = window.values.percentile_value.ok_or("a percentile")?;
            assert!(
                (found - expected).abs() < 1e-9,
                "{percentile} of {all:?}: {found}, not {expected}"
            );
            assert_eq!(window.values.sample_count, all.len() as u64);
            assert_eq!(window.values.sum, Some(all.iter().sum()));
            assert_eq!(window.values.min, all.iter().copied().reduce(f64::min));
            assert_eq!(window.values.max, all.iter().copied().reduce(f64::max));
        }
    }
    Ok(())
}

/// A store that reads the windows of all parts in one statement, and counts how often it is
/// asked. One part on its own it does not read.
#[derive(Debug, Default)]
struct OneStatement {
    asked: AtomicUsize,
    /// Whether the statement fails.
    is_down: bool,
}

#[async_trait]
impl MonitorSeriesReader for OneStatement {
    async fn read_window_aggregate(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _percentile: Option<f64>,
        _extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        Err("one part was read on its own".to_string())
    }

    async fn read_window_samples(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        Err("one part was read on its own".to_string())
    }

    async fn read_window_of_each(
        &self,
        _query: &CheckQuery<'_>,
        _apart_by: &str,
        _percentile: Option<f64>,
    ) -> OfEachPart<WindowOfPart> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.is_down {
            return Err("it does not answer".to_string());
        }
        let window = |port: usize| {
            let values = WindowAggregate {
                sample_count: 1,
                avg: Some(port as f64),
                sum: Some(port as f64),
                min: Some(port as f64),
                max: Some(port as f64),
                percentile_value: None,
            };
            let at_percentile = Vec::new();
            WindowOfPart {
                values,
                at_percentile,
            }
        };
        let of_ports = (0..500).map(|port| (format!("Gi1/{port}"), window(port)));
        // "Büro", as probes used to write it.
        let in_hex = ("42:c3:bc:72:6f".to_string(), window(7));
        Ok(Some(of_ports.chain([in_hex]).collect()))
    }

    async fn record_match_history(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _probe_id: Option<Uuid>,
        _step_id: Option<&str>,
        _checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        Ok(())
    }

    async fn write_monitor_metrics(&self, _points: &[MonitorMetricPoint]) -> Result<(), String> {
        Ok(())
    }
}

fn of_port(name: &str) -> [(String, String); 1] {
    [(INTERFACE_NAME_ATTRIBUTE.to_string(), name.to_string())]
}

/// The window of the last `minutes` of a port, as `reader` reads it.
async fn window_of(
    reader: &dyn MonitorSeriesReader,
    now: DateTime<Utc>,
    minutes: i64,
    port: &str,
) -> Result<WindowAggregate, String> {
    let start = now - ChronoDuration::minutes(minutes);
    let (project, monitor) = (Uuid::nil(), Uuid::nil());
    let of_port = of_port(port);
    reader
        .read_window_aggregate(project, monitor, METRIC, start, now, None, None, &of_port)
        .await
}

#[tokio::test]
async fn all_parts_are_read_in_one_statement() -> TestResult {
    let now = Utc::now();
    let store = OneStatement::default();
    let together = ReadTogether::new(&store, BTreeSet::new());
    for port in 0..500 {
        let window = window_of(&together, now, 5, &format!("Gi1/{port}")).await?;
        assert_eq!(window.max, Some(port as f64));
    }
    // One without a check in the window has none.
    let unknown = window_of(&together, now, 5, "Gi9/9").await?;
    assert_eq!(unknown, WindowAggregate::default());
    assert_eq!(store.asked.load(Ordering::SeqCst), 1);
    // Another window is another question.
    window_of(&together, now, 10, "Gi1/1").await?;
    assert_eq!(store.asked.load(Ordering::SeqCst), 2);

    // A store that does not answer is not asked again for every port, and none of them is taken
    // for one without a check.
    let store = OneStatement {
        is_down: true,
        ..OneStatement::default()
    };
    let together = ReadTogether::new(&store, BTreeSet::new());
    for port in ["Gi1/1", "Gi1/2"] {
        let unread = window_of(&together, now, 5, port).await;
        assert_eq!(unread, Err("it does not answer".to_string()));
    }
    assert_eq!(store.asked.load(Ordering::SeqCst), 1);
    Ok(())
}

/// What the check being judged measured counts for its own part.
#[tokio::test]
async fn what_a_check_measured_is_in_the_window_of_its_part() -> TestResult {
    let now = Utc::now();
    let measured: Vec<MonitorMetricPoint> = [("Gi1/3", 9.0), ("Gi9/9", 40.0), ("Büro", 50.0)]
        .into_iter()
        .map(|(port, value)| MonitorMetricPoint {
            project_id: Uuid::nil(),
            primary_entity_id: Uuid::nil(),
            primary_entity_type: "Monitor",
            name: METRIC.to_string(),
            point_type: "Gauge",
            time: now,
            value,
            attributes: of_port(port).into_iter().collect(),
            monitor_step_id: Some(STEP.to_string()),
            retention_days: 1,
        })
        .collect();
    let store = OneStatement::default();
    let with_this_check = WithThisCheck::new(&store, &measured);
    let together = ReadTogether::new(&with_this_check, BTreeSet::new());
    for (port, count, [min, max]) in [
        ("Gi1/3", 2, [3.0, 9.0]),
        ("Gi1/4", 1, [4.0, 4.0]),
        // It has no earlier check.
        ("Gi9/9", 1, [40.0, 40.0]),
        // Its earlier checks have the name in hex (#17787).
        ("Büro", 2, [7.0, 50.0]),
    ] {
        let window = window_of(&together, now, 5, port).await?;
        assert_eq!(window.sample_count, count, "{port}");
        assert_eq!([window.min, window.max], [Some(min), Some(max)], "{port}");
    }
    assert_eq!(store.asked.load(Ordering::SeqCst), 1);
    Ok(())
}

/// A store that cannot read them together is asked for one after the other.
#[tokio::test]
async fn a_store_that_reads_one_at_a_time_is_asked_for_each() -> TestResult {
    let now = Utc::now();
    let store = InMemoryMonitorSeriesReader::new();
    for (port, value) in [("Gi1/1", 10.0), ("Gi1/2", 20.0)] {
        let sample = SeriesSample {
            time: now,
            value,
            probe_id: None,
        };
        store.push(
            Uuid::nil(),
            METRIC,
            sample,
            of_port(port).into_iter().collect(),
        );
    }
    let together = ReadTogether::new(&store, BTreeSet::new());
    for (port, value) in [
        ("Gi1/1", Some(10.0)),
        ("Gi1/2", Some(20.0)),
        ("Gi1/3", None),
    ] {
        let window = window_of(&together, now, 5, port).await?;
        assert_eq!(window.avg, value, "{port}");
    }
    Ok(())
}
