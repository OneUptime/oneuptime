//! A monitor whose criteria look back over its checks while the store of those checks does not
//! answer, or while the checks wait to be stored (#18654): what a check says on its own still
//! opens its records, and what nobody can judge stays as it is.

use super::records::{records_on, seed_monitor, seed_project, Node, StandIns, Statuses};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::evaluator::{Evaluation, PgMonitorEvaluator};
use ou_monitor::history::{
    InMemoryMonitorSeriesReader, MonitorSeriesReader, MonitorStepSeriesScope, SeriesSample,
    WindowAggregate,
};
use ou_monitor::monitor_metrics::MonitorMetricPoint;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_workers::waiting_telemetry::{stored, waits_in_a_job};
use serde_json::{json, Map, Value};
use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

/// A store of checks that can stop answering.
#[derive(Debug, Default)]
struct Store {
    kept: InMemoryMonitorSeriesReader,
    is_down: AtomicBool,
}

impl Store {
    fn answers(&self) -> Result<&InMemoryMonitorSeriesReader, String> {
        if self.is_down.load(Ordering::SeqCst) {
            return Err("it does not answer".to_string());
        }
        Ok(&self.kept)
    }
}

#[async_trait]
impl MonitorSeriesReader for Store {
    async fn read_window_aggregate(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        percentile: Option<f64>,
        extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        self.answers()?
            .read_window_aggregate(
                project_id,
                monitor_id,
                metric_name,
                window_start,
                window_end,
                step_scope,
                percentile,
                extra_attributes,
            )
            .await
    }

    async fn read_window_samples(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        self.answers()?
            .read_window_samples(
                project_id,
                monitor_id,
                metric_name,
                window_start,
                window_end,
                step_scope,
                extra_attributes,
            )
            .await
    }

    async fn record_match_history(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        probe_id: Option<Uuid>,
        step_id: Option<&str>,
        checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        self.answers()?
            .record_match_history(project_id, monitor_id, probe_id, step_id, checks)
            .await
    }

    async fn write_monitor_metrics(&self, points: &[MonitorMetricPoint]) -> Result<(), String> {
        self.answers()?.write_monitor_metrics(points).await
    }
}

/// A criteria with an incident and an alert of its own name, which resolve on their own.
fn criteria(node: &Node, name: &str, filter: Value) -> Result<Value, Box<dyn Error>> {
    Ok(json!({
        "id": name,
        "name": name,
        "filterCondition": "All",
        "filters": [filter],
        "createIncidents": true,
        "incidents": [{
            "id": format!("{name}-incident"),
            "title": name,
            "description": name,
            "incidentSeverityId": node.id("sevHigh")?,
            "autoResolveIncident": true
        }],
        "createAlerts": true,
        "alerts": [{
            "id": format!("{name}-alert"),
            "title": name,
            "description": name,
            "alertSeverityId": node.id("aSevHigh")?,
            "autoResolveAlert": true
        }]
    }))
}

/// How many incidents and alerts a check opened, and how many it resolved.
fn opened_and_resolved(evaluation: &Evaluation) -> [usize; 4] {
    [
        evaluation.incidents_opened.len(),
        evaluation.alerts_opened.len(),
        evaluation.incidents_resolved.len(),
        evaluation.alerts_resolved.len(),
    ]
}

/// Why nobody can tell what the checks of a monitor found.
#[derive(Debug, Clone, Copy)]
enum Unread {
    StoreIsDown,
    TheyWaitToBeStored,
}

#[tokio::test]
async fn a_site_that_goes_down_is_reported_while_the_store_of_its_checks_is_down() -> TestResult {
    a_site_goes_down_while(Unread::StoreIsDown).await
}

/// The store answers with what it has, as if the last checks had not been made.
#[tokio::test]
async fn a_site_that_goes_down_is_reported_while_its_checks_wait_to_be_stored() -> TestResult {
    a_site_goes_down_while(Unread::TheyWaitToBeStored).await
}

async fn a_site_goes_down_while(unread: Unread) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    seed_project(&pool, &node, node.scenario("offline-opens")?).await?;
    let (online, offline) = (node.id("online")?, node.id("offline")?);
    let mut slow = criteria(
        &node,
        "slow",
        json!({
            "checkOn": "Response Time (in ms)",
            "filterType": "Greater Than",
            "value": 500,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": {
                "timeValueInMinutes": 10,
                "evaluateOverTimeType": "Average"
            }
        }),
    )?;
    slow["changeMonitorStatus"] = json!(true);
    slow["monitorStatusId"] = json!(offline);
    let down = criteria(
        &node,
        "down",
        json!({ "checkOn": "Is Online", "filterType": "False" }),
    )?;
    let criteria: Vec<&Map<String, Value>> = [&slow, &down]
        .into_iter()
        .filter_map(Value::as_object)
        .collect();
    let steps = node.steps_with(&criteria, Some(json!(online)));
    let monitor_id = Uuid::new_v4();
    seed_monitor(&pool, &node, monitor_id, "Shop", &steps, online).await?;
    let store = Arc::new(Store::default());
    let statuses = Statuses::at(online);
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        statuses.clone(),
        records_on(&pool, &StandIns::new(&pool), &EnvSource::new())?,
        Arc::new(LocalCacheBackend::new(100)),
    )
    .with_series_reader(store.clone())
    .with_receiving_coverage(ReceivingCoverage::new(pool.clone()).without_cache());
    let left = "what a worker that stopped left";
    let started = Utc::now();
    let check = |minute: i64, is_online: bool, response_time: u32| {
        let mut check = node.scenario("offline-opens")?["check"].clone();
        check["monitorId"] = json!(monitor_id);
        check["isOnline"] = json!(is_online);
        check["responseTimeInMs"] = json!(response_time);
        Ok::<_, Box<dyn Error>>((check, started + Duration::minutes(minute)))
    };

    let (slow_check, at) = check(0, true, 900)?;
    let evaluation = evaluator.evaluate_probe_response(&slow_check, at).await?;
    assert_eq!(evaluation.criteria_met_id.as_deref(), Some("slow"));
    assert_eq!(opened_and_resolved(&evaluation), [1, 1, 0, 0]);
    assert_eq!(evaluation.status_changed_to, Some(offline.to_string()));

    // Nobody can tell whether the site is slow still: its records and the status stay.
    match unread {
        Unread::StoreIsDown => store.is_down.store(true, Ordering::SeqCst),
        Unread::TheyWaitToBeStored => {
            waits_in_a_job(&pool, left, StdDuration::from_secs(90)).await?;
        }
    }
    let (fast_check, at) = check(1, true, 20)?;
    let evaluation = evaluator.evaluate_probe_response(&fast_check, at).await?;
    assert_eq!(evaluation.criteria_met_id, None);
    assert_eq!(opened_and_resolved(&evaluation), [0, 0, 0, 0]);
    assert_eq!(evaluation.status_changed_to, None);

    // That it is down, its check says.
    let (down_check, at) = check(2, false, 0)?;
    let evaluation = evaluator.evaluate_probe_response(&down_check, at).await?;
    assert_eq!(evaluation.criteria_met_id.as_deref(), Some("down"));
    assert_eq!(opened_and_resolved(&evaluation), [1, 1, 0, 0]);
    assert_eq!(evaluation.status_changed_to, None);

    // The store has them all again, and says that the site is fast.
    match unread {
        Unread::StoreIsDown => store.is_down.store(false, Ordering::SeqCst),
        Unread::TheyWaitToBeStored => stored(&pool, &[left.to_string()]).await?,
    }
    let (fast_check, at) = check(3, true, 20)?;
    let evaluation = evaluator.evaluate_probe_response(&fast_check, at).await?;
    assert_eq!(opened_and_resolved(&evaluation), [0, 0, 2, 2]);
    assert_eq!(evaluation.status_changed_to, Some(online.to_string()));
    Ok(())
}
