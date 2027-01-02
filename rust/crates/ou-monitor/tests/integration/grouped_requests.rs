//! An Incoming Request monitor that groups by a field of the payload, as the documentation sets
//! it up for Alertmanager and Grafana: which values a request opens an incident and an alert
//! for, and which ones it resolves (issue #17158).

use super::complete_monitoring::{
    build_evaluator_and_store, current_status, ids_of_project, seed_monitor, seed_project_fixture,
    SeededProject,
};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::InMemoryCoreStore;
use ou_monitor::evaluator::{Evaluation, PgMonitorEvaluator};
use ou_monitor::grouping::{collect_recoveries, decide_for_matched_criteria, GroupingDecision};
use ou_monitor::incoming_request::INCOMING_REQUEST;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// What Node's `IncomingRequestIncidentGrouping` reads in each of these requests, for each of
/// these settings. Three rules are not Node's: a value fires while any of its alerts does, only
/// values that fire count towards the most a request opens (issues #17764 and #18143), and an item
/// of a list that is 0 is found by its place (issue #19260).
const NODE_GROUPINGS: &str = include_str!("../fixtures/node_request_groupings.json");

/// The steps of the monitors of the documentation, as the Dashboard's form saves them
/// (`MonitorSteps.toJSON`), for a project whose ids are of one digit each.
const DASHBOARD_MONITORS: &str = include_str!("../fixtures/dashboard_request_monitors.json");

/// What a request opens, and what it resolves.
fn answer_of(request: &Value, criteria: &Map<String, Value>) -> Value {
    let mut answer = Map::new();
    match decide_for_matched_criteria(request, criteria, false).decision {
        GroupingDecision::PerKeys { matches, .. } => {
            let opens = matches
                .iter()
                .map(|one| json!([one.fingerprint, one.labels, one.root_cause]));
            answer.insert("opens".to_string(), opens.collect());
        }
        GroupingDecision::NoNew => {
            answer.insert("opens".to_string(), json!([]));
        }
        GroupingDecision::WholeMonitor { root_cause_note } => {
            answer.insert("opensForAll".to_string(), json!(root_cause_note));
        }
    }
    let mut recovered = collect_recoveries(request, &[criteria], Some("criteria"));
    if let Some(resolves) = recovered.fingerprints_by_criteria_id.remove("criteria") {
        answer.insert("resolves".to_string(), json!(resolves));
    }
    if !recovered.whole_monitor_criteria_ids.is_empty() {
        answer.insert("resolvesForAll".to_string(), json!(true));
    }
    Value::Object(answer)
}

#[test]
fn a_request_is_split_into_its_values_as_node_splits_it() -> TestResult {
    let node: Value = serde_json::from_str(NODE_GROUPINGS)?;
    let groupings = node["groupings"].as_array().ok_or("settings")?;
    let mut differences = Vec::new();
    for one in groupings {
        let criteria = Map::from_iter([
            ("id".to_string(), json!("criteria")),
            ("incidentGrouping".to_string(), one["grouping"].clone()),
        ]);
        for (name, expected) in one["answers"].as_object().ok_or("answers")? {
            let answer = answer_of(&node["requests"][name], &criteria);
            if answer != *expected {
                differences.push(format!(
                    "{} with {name}: {answer} instead of {expected}",
                    one["grouping"]
                ));
            }
        }
    }
    assert!(groupings.len() > 30);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    Ok(())
}

/// Every recovery of a request is read, and a value that fires behind them opens its incident.
#[test]
fn a_request_of_many_recoveries_is_read_to_its_end() -> TestResult {
    let monitors: Value = serde_json::from_str(DASHBOARD_MONITORS)?;
    let mut steps = monitors["By name"].clone();
    let criteria = criteria_of(&mut steps).next().ok_or("the criteria")?;
    let criteria = criteria.as_object().ok_or("its settings")?;
    let alert =
        |name: String, status: &str| json!({ "status": status, "labels": { "alertname": name } });
    let over = (0..20_000).map(|number| alert(format!("A{number}"), "resolved"));
    let alerts: Vec<Value> = over.chain([alert("Disk".into(), "firing")]).collect();
    let request = json!({ "requestBody": { "status": "firing", "alerts": alerts } });

    let GroupingDecision::PerKeys { matches, left_out } =
        decide_for_matched_criteria(&request, criteria, false).decision
    else {
        return Err("nothing fires".into());
    };
    let names: Vec<_> = matches.iter().map(|one| &one.labels["alertname"]).collect();
    assert_eq!((names, left_out), (vec![&json!("Disk")], 0));
    let recovered = collect_recoveries(&request, &[criteria], None);
    assert_eq!(recovered.fingerprints.len(), 20_000);
    Ok(())
}

/// A criteria that groups by `path`, and by `recovered` tells what has recovered.
fn grouped_by(id: usize, path: &str, recovered: &str) -> Value {
    json!({
        "id": id.to_string(),
        "incidentGrouping": {
            "groupByJSONPath": path,
            "resolvedWhenJSONPath": recovered,
            "resolvedWhenValue": "resolved",
        },
    })
}

/// The documentation allows a request of 50 MB, and no number of criteria is too many.
#[test]
fn a_large_request_is_read_once_for_all_criteria_that_group() -> TestResult {
    let text = "x".repeat(20 * 1024 * 1024);
    let request = json!({ "requestBody": {
        "status": "resolved", "host": "db-1", "text": text,
    } });
    let started = Instant::now();
    let criteria: Vec<Value> = (0..20_000)
        .map(|id| grouped_by(id, "requestBody.host", "requestBody.status"))
        .collect();
    let criteria: Vec<_> = criteria.iter().filter_map(Value::as_object).collect();
    let recovered = collect_recoveries(&request, &criteria, None);
    assert_eq!(recovered.fingerprints.len(), 1);
    assert_eq!(recovered.fingerprints_by_criteria_id.len(), criteria.len());
    assert!(started.elapsed() < StdDuration::from_secs(10));
    Ok(())
}

/// Each item of a list is asked for what a path names in it, and nobody has to keep a path short.
#[test]
fn a_long_path_is_read_once_for_all_items_of_a_list() -> TestResult {
    let items = vec![json!({}); 50_000];
    let request = json!({ "requestBody": { "items": items } });
    let long = ".x".repeat(200_000);
    let started = Instant::now();
    for path in [
        format!("requestBody.items[*]{long}"),
        // As long, in few parts.
        format!(
            "requestBody.items[*]{}",
            ".long".repeat(40_000).replacen('.', "", 20_000)
        ),
    ] {
        let criteria = grouped_by(0, &path, &path);
        let criteria = criteria.as_object().ok_or("the criteria")?;
        let taken = decide_for_matched_criteria(&request, criteria, false).decision;
        assert!(matches!(taken, GroupingDecision::WholeMonitor { .. }));
        let recovered = collect_recoveries(&request, &[criteria], Some("0"));
        assert!(recovered.fingerprints.is_empty());
        assert!(recovered.whole_monitor_criteria_ids.is_empty());
    }
    assert!(started.elapsed() < StdDuration::from_secs(20));
    Ok(())
}

/// A path of nothing but blanks is none: nothing is grouped, and no value is said to be missing.
#[test]
fn a_blank_path_groups_nothing() -> TestResult {
    let criteria = json!({ "id": "criteria", "incidentGrouping": { "groupByJSONPath": "  " } });
    let criteria = criteria.as_object().ok_or("the criteria")?;
    let request = json!({ "requestBody": { "status": "firing" } });
    let whole_monitor = GroupingDecision::WholeMonitor {
        root_cause_note: None,
    };
    assert_eq!(
        decide_for_matched_criteria(&request, criteria, false).decision,
        whole_monitor
    );
    Ok(())
}

/// One of the documentation's monitors, and what its requests made of it.
struct Receiver {
    pool: PgPool,
    seeded: SeededProject,
    store: Arc<InMemoryCoreStore>,
    evaluator: PgMonitorEvaluator,
    monitor_id: Uuid,
    started: DateTime<Utc>,
}

impl Receiver {
    /// The monitor `name` of the documentation, after `change` to its steps.
    async fn of_docs(
        pool: &PgPool,
        name: &str,
        change: impl FnOnce(&mut Value),
    ) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let seeded = seed_project_fixture(pool).await?;
        let (evaluator, store) =
            build_evaluator_and_store(pool, Arc::new(LocalCacheBackend::new(100)))?;
        let monitors: Value = serde_json::from_str(DASHBOARD_MONITORS)?;
        let mut steps = ids_of_project(&seeded, &monitors[name])?;
        change(&mut steps);
        let monitor_id =
            seed_monitor(pool, &store, &seeded, INCOMING_REQUEST, steps, None, true).await?;
        Ok(Self {
            pool: pool.clone(),
            seeded,
            store,
            evaluator,
            monitor_id,
            started: Utc::now(),
        })
    }

    /// The notification `number` of the tool: its alerts by name, and what each says.
    async fn told(
        &self,
        number: i64,
        alerts: &[(&str, &str)],
    ) -> Result<Evaluation, Box<dyn Error + Send + Sync>> {
        let at = self.started + Duration::seconds(number);
        let is_firing = alerts.iter().any(|(_, status)| *status == "firing");
        let alerts: Vec<Value> = alerts
            .iter()
            .map(|(name, status)| {
                json!({
                    "status": status,
                    "labels": { "alertname": name, "instance": "web-1" },
                    "annotations": {},
                    "startsAt": "2026-01-05T10:00:00Z",
                    "fingerprint": format!("a1b2c3-{name}"),
                })
            })
            .collect();
        let request = json!({
            "monitorId": self.monitor_id,
            "incomingRequestReceivedAt": at.to_rfc3339(),
            "requestHeaders": { "content-type": "application/json" },
            "requestBody": {
                "receiver": "oneuptime",
                "status": if is_firing { "firing" } else { "resolved" },
                "alerts": alerts,
                "commonLabels": { "alertname": "Shop", "instance": "web-1" },
                "version": "4",
            },
        });
        Ok(self
            .evaluator
            .evaluate_incoming_request(&request, None, at)
            .await?)
    }

    /// The alerts of the tool that have an open record of `table`, and how many records there
    /// are in all.
    async fn records(&self, table: &str) -> Result<(Vec<String>, i64), sqlx::Error> {
        let rows: Vec<(String, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT (SELECT string_agg(label.value, ', ')
                         FROM jsonb_each_text(record."seriesLabels"::jsonb) label) AS "alert",
                      state."isResolvedState" FROM "{table}" record
               JOIN "{table}State" state ON state."_id" = record."current{table}StateId"
               WHERE record."projectId" = $1 ORDER BY "alert""#
        )))
        .bind(self.seeded.project_id)
        .fetch_all(&self.pool)
        .await?;
        let all = rows.len() as i64;
        let open = rows.into_iter().filter(|(_, is_resolved)| !is_resolved);
        let alert = |(label, _): (String, bool)| label.replace("a1b2c3-", "");
        Ok((open.map(alert).collect(), all))
    }

    /// What the check of the last notification says of values that it left out.
    async fn left_out(&self) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT event->>'title' FROM "Monitor", jsonb_array_elements(
                   "incomingMonitorRequest"::jsonb->'evaluationSummary'->'events') event
               WHERE "_id" = $1 AND event->>'type' = 'series-left-out'"#,
        )
        .bind(self.monitor_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Asserts that these alerts have an open incident and an open alert each, `all` of each
    /// were ever opened, and the monitor is Offline as long as one is open.
    async fn stands_at(&self, open: &[&str], all: i64, when: &str) -> TestResult {
        for table in ["Incident", "Alert"] {
            let expected = (open.iter().map(ToString::to_string).collect(), all);
            assert_eq!(self.records(table).await?, expected, "{table}: {when}");
        }
        let status = if open.is_empty() {
            self.seeded.online_status_id
        } else {
            self.seeded.offline_status_id
        };
        let current = current_status(&self.store, self.monitor_id).await?;
        assert_eq!(current, status.to_string(), "{when}");
        Ok(())
    }
}

#[tokio::test]
async fn each_alert_of_a_tool_has_an_incident_that_its_recovery_resolves() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for monitor in ["Alertmanager", "Grafana", "By name"] {
        let tool = Receiver::of_docs(&pool, monitor, |_| {}).await?;

        tool.told(1, &[("Disk", "firing"), ("Cpu", "firing")])
            .await?;
        tool.stands_at(&["Cpu", "Disk"], 2, "two alerts fire")
            .await?;
        // Alertmanager says it again every few hours.
        tool.told(2, &[("Disk", "firing"), ("Cpu", "firing")])
            .await?;
        tool.stands_at(&["Cpu", "Disk"], 2, "and still do").await?;
        tool.told(3, &[("Disk", "resolved"), ("Cpu", "firing")])
            .await?;
        tool.stands_at(&["Cpu"], 2, "one has recovered").await?;
        tool.told(4, &[("Cpu", "resolved")]).await?;
        tool.stands_at(&[], 2, "the last has recovered").await?;

        // Of an alert that nobody has heard of, or whose incident is closed: alone, and with
        // one that fires.
        tool.told(5, &[("Late", "resolved"), ("Disk", "resolved")])
            .await?;
        tool.stands_at(&[], 2, "a recovery opens nothing").await?;
        tool.told(6, &[("Late", "resolved"), ("Disk", "firing")])
            .await?;
        tool.stands_at(&["Disk"], 3, "beside one that fires")
            .await?;
        tool.told(7, &[("Disk", "resolved")]).await?;
        tool.stands_at(&[], 3, "until it recovers too").await?;

        // Each incident is of its own alert, also where its title places what it groups by.
        let titles: Vec<String> = sqlx::query_scalar(
            r#"SELECT "title" FROM "Incident" WHERE "projectId" = $1 ORDER BY "title""#,
        )
        .bind(tool.seeded.project_id)
        .fetch_all(&pool)
        .await?;
        if monitor == "By name" {
            // A value of three letters stands in many a title that does not name its series.
            let cpu = "Cpu fires - Alertname: Cpu";
            assert_eq!(titles, [cpu, "Disk fires", "Disk fires"]);
        } else {
            assert!(titles.iter().all(|title| title.starts_with("Shop")));
        }
    }
    Ok(())
}

/// Two servers of one alert, whose recovery stands before or after the one that still fires.
#[tokio::test]
async fn an_incident_is_open_while_one_of_its_alerts_fires() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (fires, is_over) = (("Disk", "firing"), ("Disk", "resolved"));
    for one_fires in [[is_over, fires], [fires, is_over]] {
        let tool = Receiver::of_docs(&pool, "By name", |_| {}).await?;
        tool.told(1, &one_fires).await?;
        tool.stands_at(&["Disk"], 1, "it opens when one fires")
            .await?;
        tool.told(2, &one_fires).await?;
        tool.stands_at(&["Disk"], 1, "it stays open").await?;
        tool.told(3, &[is_over, is_over]).await?;
        tool.stands_at(&[], 1, "both have recovered").await?;
    }
    Ok(())
}

/// **Max incidents per request** counts each value that fires, once. Whatever stands behind that
/// many still says how the values are that are known, and which have recovered.
#[tokio::test]
async fn a_request_opens_no_more_incidents_than_its_criteria_allows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let tool = Receiver::of_docs(&pool, "By name", |steps| {
        for criteria in criteria_of(steps).filter(|one| one["createIncidents"] == json!(true)) {
            criteria["incidentGrouping"]["maxKeysPerPayload"] = json!(2);
        }
    })
    .await?;
    let fires = |name| (name, "firing");
    let is_over = |name| (name, "resolved");

    let five = [
        fires("Disk"),
        fires("Disk"),
        fires("Cpu"),
        fires("Fan"),
        fires("Disk"),
    ];
    tool.told(1, &five).await?;
    tool.stands_at(&["Cpu", "Disk"], 2, "one value three times")
        .await?;
    assert_eq!(tool.left_out().await?, ["Values left out: 1"]);

    tool.told(
        2,
        &[is_over("Cpu"), is_over("Disk"), fires("Fan"), fires("Disk")],
    )
    .await?;
    tool.stands_at(&["Disk", "Fan"], 3, "a recovery takes no place")
        .await?;
    assert!(tool.left_out().await?.is_empty());

    let two_and_recoveries = [fires("Net"), fires("Ram"), is_over("Fan"), is_over("Disk")];
    tool.told(3, &two_and_recoveries).await?;
    tool.stands_at(&["Net", "Ram"], 5, "recoveries behind two that fire")
        .await?;

    let ram_last = [
        is_over("Ram"),
        fires("Disk"),
        fires("Fan"),
        fires("Net"),
        fires("Ram"),
    ];
    tool.told(4, &ram_last).await?;
    tool.stands_at(&["Disk", "Net", "Ram"], 6, "Ram's second alert fires")
        .await?;
    Ok(())
}

/// The first criteria takes every notification, also one of nothing but recoveries.
#[tokio::test]
async fn a_recovery_opens_nothing_for_a_criteria_that_it_meets() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for by_status_of in ["requestBody.alerts[*].status", "requestBody.status"] {
        let tool = Receiver::of_docs(&pool, "By name", |steps| {
            for criteria in criteria_of(steps) {
                let is_firing = criteria["createIncidents"] == json!(true);
                let body = if is_firing {
                    "alerts"
                } else {
                    "nothing says so"
                };
                criteria["filters"][0]["value"] = json!(body);
                if is_firing {
                    criteria["incidentGrouping"]["resolvedWhenJSONPath"] = json!(by_status_of);
                }
            }
        })
        .await?;
        tool.told(1, &[("Late", "resolved")]).await?;
        assert_eq!(tool.records("Incident").await?, (vec![], 0));
        tool.told(2, &[("Disk", "firing")]).await?;
        assert_eq!(tool.records("Alert").await?, (vec!["Disk".to_string()], 1));
        tool.told(3, &[("Disk", "resolved"), ("Late", "resolved")])
            .await?;
        tool.stands_at(&[], 1, by_status_of).await?;
    }
    Ok(())
}

/// An incident that was opened before the update, and stayed open: the next recovery of its
/// value resolves it. So does one of all alerts, which was opened where the path is in braces.
#[tokio::test]
async fn an_incident_open_since_the_upgrade_is_resolved_by_the_next_recovery() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    // The fingerprint of `alertname=Disk`, on Node as on Rust.
    for (fingerprint, title) in [
        (Some("5e7b9b0fa47fee66"), "Disk fires"),
        (None, "{{alertname}} fires"),
    ] {
        let tool = Receiver::of_docs(&pool, "By name", |_| {}).await?;
        tool.told(1, &[("Disk", "firing")]).await?;
        for table in ["Incident", "Alert"] {
            let written: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "seriesFingerprint" FROM "{table}" WHERE "projectId" = $1"#
            )))
            .bind(tool.seeded.project_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(written.as_deref(), Some("5e7b9b0fa47fee66"));
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" SET "seriesFingerprint" = $2, "title" = $3
                   WHERE "projectId" = $1"#
            )))
            .bind(tool.seeded.project_id)
            .bind(fingerprint)
            .bind(title)
            .execute(&pool)
            .await?;
        }
        tool.told(2, &[("Disk", "resolved")]).await?;
        tool.stands_at(&[], 1, title).await?;
    }
    Ok(())
}

/// The criteria of a monitor's only step.
fn criteria_of(steps: &mut Value) -> impl Iterator<Item = &mut Value> {
    let path =
        "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray";
    steps
        .pointer_mut(path)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(|criteria| criteria.get_mut("value"))
}
